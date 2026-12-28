// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's backup: the SDK's `backup` interface (shell only) served
//! over `crates/archive`. See `docs/archive.md`.
//!
//! - The settings (where, whether on their own, how often) and the last
//!   snapshot saved from here are kept in `backup/`, which is never in a
//!   snapshot.
//! - A save runs while the engine runs: the apps' database and the vector
//!   store are stopped for it ([`Pause`]), and the registry is copied whole.
//! - The key is kept in the key store, and sealed beside the snapshots to
//!   every computer of the account that may open it and to the owner
//!   phone wallet ([`openers`]); no service and no recovery kit holds it.
//! - A restore is fetched while the engine runs and put in place at its
//!   next start, by [`apply_at_start`], before anything opens the data.
//! - Every change, progress included, goes to the shell's status
//!   subscription.

mod calls;
mod cloud;
mod errors;
mod kept;
mod key;
pub mod openers;
mod opening;
mod place;
mod progress;
mod schedule;

use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use archive::Head;
use capsule_core::{CapsulePaths, Clock};
use isonomic_proto::backup::{Backup as State, Running, Snapshot, WalletSigning, Work};
use isonomic_proto::{Call, Reply, WireError};
use tokio::sync::{broadcast, Notify};
use vault::Vault;

pub use cloud::Cloud;
pub use openers::Account;
pub use place::{CloudVault, Reach, Store, Unopened};

pub type BoxFuture<'a, T> = Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Blocking work for a save, run while the services it reads are still.
pub type Still = Box<dyn FnOnce() + Send + 'static>;

/// The services a save needs still: the engine stops them, holds back any
/// start of them, runs the save, and starts again what it stopped.
pub trait Pause: Send + Sync + 'static {
    /// Runs `work` on a blocking thread while they are stopped. An error
    /// means they could not be stopped, and `work` did not run.
    fn still(&self, work: Still) -> BoxFuture<'_, Result<(), String>>;
}

/// Nothing to stop: a test engine without services.
pub struct NoPause;

impl Pause for NoPause {
    fn still(&self, work: Still) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(work)
                .await
                .map_err(|e| e.to_string())
        })
    }
}

/// What the backup works with.
pub struct Options {
    pub paths: CapsulePaths,
    /// This Capsule's ID: the name its snapshots are kept under.
    pub capsule_id: String,
    /// This build's version, written in each snapshot.
    pub engine: String,
    pub vault: Arc<dyn Vault>,
    /// The account this computer is in, which says who opens its backups;
    /// none for an engine that keeps none (it opens only its own).
    pub account: Option<Arc<dyn Account>>,
    pub pause: Arc<dyn Pause>,
    pub clock: Arc<dyn Clock>,
    /// The account's Cloud Vault, where this build reaches it.
    pub cloud: Option<Arc<dyn CloudVault>>,
    /// Whether the network may be used now: false while "Only this
    /// device" is on.
    pub remote: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// The backup, shared by the broker and the schedule.
#[derive(Clone)]
pub struct BackupService(Arc<Inner>);

pub(crate) struct Inner {
    options: Options,
    kept: Mutex<kept::Kept>,
    running: Mutex<Option<Run>>,
    /// One `backup.configure` at a time, across its wait for Vault.
    configuring: tokio::sync::Mutex<()>,
    changes: broadcast::Sender<State>,
    /// The settings or the last snapshot changed: the schedule looks again.
    wake: Notify,
    /// The phone wallet while a call waits on it.
    signing: Mutex<Option<WalletSigning>>,
    /// One phone signing at a time.
    phone: tokio::sync::Mutex<()>,
    /// Who opens the backup, as kept last ([`openers::kept`]).
    shown: Mutex<Option<isonomic_proto::backup::Openers>>,
    /// Held while who opens the backup changes: what this computer keeps of
    /// it and the list at the destination, read and written as one.
    openers: Mutex<()>,
}

/// A save or a fetch that runs.
pub(crate) struct Run {
    what: Work,
    done: u64,
    total: Option<u64>,
    /// Set by `backup.restore_cancel` for a fetch.
    stop: Arc<AtomicBool>,
}

impl BackupService {
    pub fn new(options: Options) -> Self {
        let kept = kept::read(options.paths.root());
        let shown = openers::kept::read(options.paths.root()).shown;
        let (changes, _) = broadcast::channel(64);
        Self(Arc::new(Inner {
            options,
            kept: Mutex::new(kept),
            running: Mutex::new(None),
            configuring: tokio::sync::Mutex::new(()),
            changes,
            wake: Notify::new(),
            signing: Mutex::new(None),
            phone: tokio::sync::Mutex::new(()),
            shown: Mutex::new(shown),
            openers: Mutex::new(()),
        }))
    }

    /// The backup as it stands.
    pub fn state(&self) -> State {
        self.0.state()
    }

    /// Runs backups on their own, as the settings say, until the task is
    /// aborted.
    pub fn schedule(&self) -> tokio::task::JoinHandle<()> {
        let looking = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || looking.look_at_openers());
        tokio::spawn(schedule::run(Arc::clone(&self.0)))
    }
}

impl Inner {
    fn now(&self) -> u64 {
        u64::try_from(self.options.clock.now_unix()).unwrap_or(0)
    }

    /// The backup saves from here go on with: the one this Capsule was
    /// restored from, else its own.
    pub(crate) fn backup(&self) -> String {
        let kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        kept.backup
            .clone()
            .unwrap_or_else(|| self.options.capsule_id.clone())
    }

    fn root(&self) -> &std::path::Path {
        self.options.paths.root()
    }

    pub(crate) fn snapshot(&self, backup: &str, head: &Head) -> Snapshot {
        Snapshot {
            backup: backup.to_string(),
            number: head.number,
            made_at: head.at,
            bytes: head.bytes,
            computer: None,
        }
    }

    fn state(&self) -> State {
        let kept = self.kept.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let vault = self.vault_usage(kept.destination.as_ref());
        let running = self.running.lock().unwrap_or_else(|p| p.into_inner());
        let restore = archive::waiting(&self.options.paths)
            .then(|| kept::read_waiting(self.root()))
            .flatten();
        State {
            next_at: schedule::next_at(&kept),
            vault,
            destination: kept.destination,
            automatic: kept.automatic,
            every: kept.every,
            last: kept
                .last
                .as_ref()
                .map(|head| self.snapshot(&self.backup(), head)),
            running: running.as_ref().map(|run| Running {
                what: run.what,
                done: run.done,
                total: run.total,
            }),
            problem: kept.problem,
            restore,
            openers: self
                .options
                .account
                .as_ref()
                .and_then(|_| self.shown.lock().unwrap_or_else(|p| p.into_inner()).clone()),
            signing: self
                .signing
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone(),
        }
    }

    /// Sends the backup as it now stands to every subscriber.
    pub(crate) fn changed(&self) {
        let _ = self.changes.send(self.state());
    }

    /// Keeps `change` to the settings, then tells everyone.
    pub(crate) fn keep(&self, change: impl FnOnce(&mut kept::Kept)) -> Result<(), WireError> {
        {
            let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
            let mut next = kept.clone();
            change(&mut next);
            kept::write(self.root(), &next).map_err(|e| {
                errors::code(
                    isonomic_proto::ErrorCode::Internal,
                    format!("the backup settings were not kept: {e}"),
                )
            })?;
            *kept = next;
        }
        self.wake.notify_one();
        self.changed();
        Ok(())
    }
}

impl broker::Backup for BackupService {
    fn call(&self, call: Call) -> broker::agents::BoxFuture<'_, Result<Reply, WireError>> {
        Box::pin(calls::answer(Arc::clone(&self.0), call))
    }

    fn changes(&self) -> Option<broadcast::Receiver<State>> {
        Some(self.0.changes.subscribe())
    }
}

/// Puts a fetched restore in place, at the engine's start, while it holds
/// its lock and before anything opens the Capsule's data. `stamp` names
/// the folder for what was there. Returns that folder when a restore was
/// put in place.
///
/// An error means the Capsule must not be opened: a restore is partly in
/// place, and the next start goes on with it. A restore that fails before
/// anything moved (the Capsule was used since the fetch, say) is thrown
/// away and logged, and the start goes on.
pub fn apply_at_start(paths: &CapsulePaths, stamp: &str) -> Result<Option<String>, String> {
    let begun = paths.root().join("restore").join("adapted");
    if !archive::waiting(paths) && !begun.exists() {
        return Ok(None);
    }
    let quiet = archive::Quiet::starting(paths);
    match archive::apply(&quiet, stamp) {
        Ok(applied) => {
            if let Err(e) = kept::restored(paths.root()) {
                capsule_core::log::line(&format!(
                    "backup: the restored backup was not kept as the one to go on with ({e}); \
                     the next save starts this Capsule's own"
                ));
                kept::forget_waiting(paths.root());
            }
            Ok(applied.map(|a| a.set_aside.display().to_string()))
        }
        // Partly in place: the Capsule must not be opened.
        Err(e) if begun.exists() => Err(e.to_string()),
        // Nothing moved: the Capsule is as it was. The restore goes, so
        // that the engine starts and the person can try again.
        Err(e) => {
            capsule_core::log::line(&format!(
                "backup: the restore was not put in place and was thrown away: {e}"
            ));
            kept::forget_waiting(paths.root());
            archive::discard(paths).map_err(|e| e.to_string())?;
            Ok(None)
        }
    }
}
