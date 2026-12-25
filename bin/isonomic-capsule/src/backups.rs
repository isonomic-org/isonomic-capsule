// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backup in the engine (`crates/backup`): a fetched restore put in
//! place at the start, saves that stop the apps' database and the vector
//! store while they read them, the key sealed for the person's recovery
//! kit, and the schedule.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use backup::{BackupService, BoxFuture, Options, Pause, Seal};
use capsule_core::{CapsulePaths, ServiceState};
use supervisor::{postgres, vector, Stack};
use zeroize::Zeroizing;

use crate::{log, AnyError};

/// Before anything opens the Capsule's data: a restore fetched before the
/// last stop goes in place. One partly in place stops the start, so that
/// nothing opens a Capsule half of one and half of the other.
pub(crate) fn put_in_place(paths: &CapsulePaths) -> Result<(), AnyError> {
    let now = capsule_core::Clock::now_unix(&capsule_core::SystemClock);
    let stamp = registry::check::stamp(u64::try_from(now).unwrap_or(0));
    match backup::apply_at_start(paths, &stamp) {
        Ok(Some(aside)) => log(format!(
            "backup: a restore is in place; what was here is in {aside}"
        )),
        Ok(None) => {}
        Err(e) => return Err(format!("a restore is not fully in place ({e}); start again").into()),
    }
    Ok(())
}

/// The services a save stops, and the ones it stopped.
struct StackPause {
    stack: Arc<Stack>,
    stopped: Mutex<Vec<&'static str>>,
    /// The engine is stopping: nothing is started again.
    closing: Arc<AtomicBool>,
}

impl Pause for StackPause {
    fn pause(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let mut stopped = Vec::new();
            for name in [postgres::NAME, vector::NAME] {
                let Some(service) = self.stack.get(name) else {
                    continue;
                };
                if service.state() == ServiceState::Healthy {
                    service.stop().await;
                    stopped.push(name);
                }
            }
            *self.stopped.lock().unwrap_or_else(|p| p.into_inner()) = stopped;
            Ok(())
        })
    }

    fn resume(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let stopped =
                std::mem::take(&mut *self.stopped.lock().unwrap_or_else(|p| p.into_inner()));
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            for name in stopped {
                let started = match name {
                    postgres::NAME => match self.stack.get(name) {
                        Some(service) => {
                            service.start().await.map(|_| ()).map_err(|e| e.to_string())
                        }
                        None => Ok(()),
                    },
                    _ => self
                        .stack
                        .ensure_started(name)
                        .await
                        .map_err(|e| e.to_string()),
                };
                if let Err(e) = started {
                    log(format!(
                        "backup: {name} did not start again after a save: {e}"
                    ));
                }
            }
        })
    }
}

/// The person's recovery kit, from the engine's identity.
struct Kit(identity::IdentityService);

impl Seal for Kit {
    fn current(&self) -> Option<(String, Zeroizing<[u8; 32]>)> {
        self.0.backup_seal().map(|seal| (seal.recovery, seal.key))
    }
    fn of(&self, kit: &str) -> Option<Zeroizing<[u8; 32]>> {
        self.0.backup_seal_of(kit)
    }
}

/// The backup and its schedule, until [`Backups::stop`].
pub(crate) struct Backups {
    pub service: BackupService,
    schedule: tokio::task::JoinHandle<()>,
    closing: Arc<AtomicBool>,
}

pub(crate) fn serve(
    paths: &CapsulePaths,
    capsule_id: &str,
    secrets: Arc<dyn vault::Vault>,
    identity: identity::IdentityService,
    stack: Arc<Stack>,
) -> Backups {
    let closing = Arc::new(AtomicBool::new(false));
    let service = BackupService::new(Options {
        paths: paths.clone(),
        capsule_id: capsule_id.to_string(),
        engine: env!("CARGO_PKG_VERSION").to_string(),
        vault: secrets,
        seal: Arc::new(Kit(identity)),
        pause: Arc::new(StackPause {
            stack,
            stopped: Mutex::new(Vec::new()),
            closing: Arc::clone(&closing),
        }),
        clock: Arc::new(capsule_core::SystemClock),
    });
    let schedule = service.schedule();
    Backups {
        service,
        schedule,
        closing,
    }
}

impl Backups {
    /// No save starts from here on, and none that runs starts the
    /// services again.
    pub(crate) fn stop(&self) {
        self.closing.store(true, Ordering::SeqCst);
        self.schedule.abort();
    }
}
