// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backup in the engine (`crates/backup`): a fetched restore put in
//! place at the start, saves that stop the apps' database and the vector
//! store while they read them, the key sealed for the person's recovery
//! kit, and the schedule.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use backup::{BackupService, BoxFuture, Options, Pause, Seal, Still};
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

/// The services a save stops.
struct StackPause {
    stack: Arc<Stack>,
    /// The engine is stopping: nothing is started again.
    closing: Arc<AtomicBool>,
}

/// How long a save waits for a service that is starting.
const SETTLE: Duration = Duration::from_secs(120);

impl Pause for StackPause {
    fn still(&self, work: Still) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            // No start of the vector store until the save is read.
            let held = self.stack.hold_starts(vector::NAME).await;
            let mut stopped = Vec::new();
            for name in [postgres::NAME, vector::NAME] {
                let Some(service) = self.stack.get(name) else {
                    continue;
                };
                // One still starting (the engine's own start) settles first.
                let mut state = service.subscribe();
                let settled = state.wait_for(|s| *s != ServiceState::Starting);
                if tokio::time::timeout(SETTLE, settled).await.is_err() {
                    self.start_again(stopped, held).await;
                    return Err(format!("{name} is still starting; try again in a while"));
                }
                if service.state() == ServiceState::Healthy {
                    service.stop().await;
                    stopped.push(name);
                }
            }
            let done = tokio::task::spawn_blocking(work).await;
            self.start_again(stopped, held).await;
            done.map_err(|e| e.to_string())
        })
    }
}

impl StackPause {
    async fn start_again(&self, stopped: Vec<&'static str>, held: Option<impl Send>) {
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        let database = self.stack.get(postgres::NAME);
        if let Some(database) = database.filter(|_| stopped.contains(&postgres::NAME)) {
            if let Err(e) = database.start().await {
                log(format!(
                    "backup: the database did not start again after a save: {e}"
                ));
            }
        }
        drop(held);
        if stopped.contains(&vector::NAME) {
            if let Err(e) = self.stack.ensure_started(vector::NAME).await {
                log(format!(
                    "backup: the vector store did not start again after a save: {e}"
                ));
            }
        }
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
    remote: Arc<dyn Fn() -> bool + Send + Sync>,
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
            closing: Arc::clone(&closing),
        }),
        clock: Arc::new(capsule_core::SystemClock),
        // No client for the account's Cloud Vault is linked into this
        // build yet: choosing it says so.
        cloud: None,
        remote,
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
