// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The account's Cloud Vault as the destination, through the backup calls.
//! Vault is a stand-in here: a folder behind [`CloudVault`], which can be
//! cut off, and which can ask for a way to find the account as Vault does.
//! What is checked is the engine's side: choosing it, saving, listing,
//! restoring on a new computer, finding the account with the phone wallet,
//! the remote switch, and a build with no way to Vault.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use archive::Folder;
mod common;

use backup::openers::stand_in::{account, fingerprint, join_by_wallet, Account, Shared};
use backup::{
    BackupService, BoxFuture, CloudVault, NoPause, Options, Pause, Reach, Still, Store, Unopened,
};
use broker::Backup as _;
use capsule_core::{CapsulePaths, ManualClock};
use common::refused;
use isonomic_proto::backup::{
    Approve, BackUpNow, Configure, Destination, ListSnapshots, Plan, Restore, Snapshot, Vault,
    WalletLink,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};

/// The account's Vault: a folder every computer shares, unless cut off.
/// One that `finds` only opens for a computer that brings the account's
/// opening, or the wallet's root, as Vault finds an account by them.
struct StandIn {
    folder: PathBuf,
    away: AtomicBool,
    finds: bool,
}

impl CloudVault for StandIn {
    fn open(&self, reach: &Reach<'_>) -> Result<Arc<dyn Store>, Unopened> {
        if self.away.load(Ordering::SeqCst) {
            return Err(Unopened::Unreachable("no answer".into()));
        }
        if self.finds && reach.opening.is_none() && reach.root.is_none() {
            return Err(Unopened::NeedsWallet);
        }
        std::fs::create_dir_all(&self.folder).map_err(|e| Unopened::Unreachable(e.to_string()))?;
        Ok(Arc::new(Folder::new(&self.folder)))
    }
    fn usage(&self) -> Option<Vault> {
        Some(Vault {
            plan: Plan::Testing,
            used: 7,
        })
    }
}

/// Turns "Only this device" on as a save's services are stilled, then
/// lets the save run.
struct SwitchOff(Arc<AtomicBool>);

impl Pause for SwitchOff {
    fn still(&self, work: Still) -> BoxFuture<'_, Result<(), String>> {
        self.0.store(false, Ordering::SeqCst);
        NoPause.still(work)
    }
}

struct Computer {
    service: BackupService,
    remote: Arc<AtomicBool>,
    /// What a start of the engine again keeps.
    at: (PathBuf, Option<Arc<StandIn>>, Arc<dyn backup::Account>),
    keys: Arc<dyn vault::Vault>,
}

/// The only computer of an account, saving to `cloud`.
fn computer(root: &Path, cloud: Option<Arc<StandIn>>) -> Computer {
    computer_with(root, cloud, |_| Arc::new(NoPause))
}

/// Computer `seed` of `book`, saving to `cloud`.
fn in_account(root: &Path, cloud: &Arc<StandIn>, book: &Shared, seed: u8) -> Computer {
    let account = Account {
        book: Arc::clone(book),
        seed,
    };
    let cloud = Some(Arc::clone(cloud));
    built(
        root,
        cloud,
        |_| Arc::new(NoPause),
        Arc::new(account),
        keys(),
    )
}

fn keys() -> Arc<dyn vault::Vault> {
    Arc::new(vault::MemoryVault::default())
}

/// The only computer of an account, saving to `cloud` and stilling its
/// services with `pause`.
fn computer_with(
    root: &Path,
    cloud: Option<Arc<StandIn>>,
    pause: impl FnOnce(Arc<AtomicBool>) -> Arc<dyn Pause>,
) -> Computer {
    let only = Account {
        book: account(false, vec![(1, 0)]),
        seed: 1,
    };
    built(root, cloud, pause, Arc::new(only), keys())
}

fn built(
    root: &Path,
    cloud: Option<Arc<StandIn>>,
    pause: impl FnOnce(Arc<AtomicBool>) -> Arc<dyn Pause>,
    account: Arc<dyn backup::Account>,
    keys: Arc<dyn vault::Vault>,
) -> Computer {
    let paths = CapsulePaths::new(root);
    let capsule_id = capsule_core::format::open(&paths, "0.9.0")
        .unwrap()
        .capsule_id;
    drop(registry::Store::open(&paths.registry_db()).unwrap());
    let remote = Arc::new(AtomicBool::new(true));
    let (on, pause) = (Arc::clone(&remote), pause(Arc::clone(&remote)));
    let service = BackupService::new(Options {
        paths,
        capsule_id,
        engine: "0.9.0".into(),
        vault: Arc::clone(&keys),
        account: Some(Arc::clone(&account)),
        pause,
        clock: Arc::new(ManualClock::at(1_800_000_000)),
        cloud: cloud.clone().map(|c| c as Arc<dyn CloudVault>),
        remote: Arc::new(move || on.load(Ordering::SeqCst)),
    });
    Computer {
        service,
        remote,
        at: (root.to_path_buf(), cloud, account),
        keys,
    }
}

impl Computer {
    /// The engine started again: a fetched restore goes in place first.
    fn restarted(self) -> Computer {
        let ((root, cloud, account), keys) = (self.at, self.keys);
        drop(self.service);
        backup::apply_at_start(&CapsulePaths::new(&root), "restored").unwrap();
        built(&root, cloud, |_| Arc::new(NoPause), account, keys)
    }

    async fn call(&self, call: Call) -> Result<Reply, WireError> {
        self.service.call(call).await
    }

    async fn to_vault(&self) -> Result<Reply, WireError> {
        let change = Configure {
            destination: Some(Destination::Vault {}),
            ..Configure::default()
        };
        self.call(Call::BackupConfigure(change)).await
    }

    async fn now(&self) -> Result<Snapshot, WireError> {
        match self
            .call(Call::BackupNow(BackUpNow { after: None }))
            .await?
        {
            Reply::Snapshot(s) => Ok(s),
            other => panic!("{other:?}"),
        }
    }

    async fn list(&self, vault: bool) -> Result<Vec<Snapshot>, WireError> {
        let list = ListSnapshots {
            folder: None,
            vault,
        };
        match self.call(Call::BackupSnapshots(list)).await? {
            Reply::Snapshots(s) => Ok(s.items),
            other => panic!("{other:?}"),
        }
    }
}

fn stand_in(dir: &Path) -> Arc<StandIn> {
    Arc::new(StandIn {
        folder: dir.join("vault"),
        away: AtomicBool::new(false),
        finds: false,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_with_no_way_to_vault_says_so_and_keeps_its_destination() {
    let dir = tempfile::tempdir().unwrap();
    let one = computer(&dir.path().join("one"), None);
    refused(one.to_vault().await, ErrorCode::BackupUnreachable);
    assert_eq!(one.service.state().destination, None);
    refused(one.list(true).await, ErrorCode::BackupUnreachable);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_this_device_keeps_vault_off() {
    let dir = tempfile::tempdir().unwrap();
    let one = computer(&dir.path().join("one"), Some(stand_in(dir.path())));
    one.remote.store(false, Ordering::SeqCst);
    refused(one.to_vault().await, ErrorCode::RemoteDisabled);
    refused(one.list(true).await, ErrorCode::RemoteDisabled);

    one.remote.store(true, Ordering::SeqCst);
    one.to_vault().await.unwrap();
    one.remote.store(false, Ordering::SeqCst);
    refused(one.now().await, ErrorCode::RemoteDisabled);
    let problem = one.service.state().problem.unwrap();
    assert_eq!(problem.code, ErrorCode::RemoteDisabled);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_to_vault_is_listed_and_restored_on_a_new_computer() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = stand_in(dir.path());
    let book = account(false, vec![(1, 0), (2, 3)]);
    let one = in_account(&dir.path().join("one"), &cloud, &book, 1);
    one.to_vault().await.unwrap();
    let state = one.service.state();
    assert_eq!(state.destination, Some(Destination::Vault {}));
    assert_eq!(
        state.vault.map(|v| (v.plan, v.used)),
        Some((Plan::Testing, 7))
    );

    let saved = one.now().await.unwrap();
    assert_eq!(one.list(false).await.unwrap(), vec![saved.clone()]);
    assert_eq!(one.list(true).await.unwrap(), vec![saved.clone()]);

    // Vault out of reach: kept as the problem until a save works.
    cloud.away.store(true, Ordering::SeqCst);
    refused(one.now().await, ErrorCode::BackupUnreachable);
    let problem = one.service.state().problem.unwrap();
    assert_eq!(problem.code, ErrorCode::BackupUnreachable);
    cloud.away.store(false, Ordering::SeqCst);

    let new = in_account(&dir.path().join("new"), &cloud, &book, 2);
    let listed = new.list(true).await.unwrap();
    assert_eq!(listed, vec![saved.clone()]);
    let restore = Restore::of(&Destination::Vault {}, &saved).unwrap();
    common::refused(
        new.call(Call::BackupRestore(restore.clone())).await,
        ErrorCode::BackupNeedsApproval,
    );
    let approve = Approve {
        device: fingerprint(2),
    };
    one.call(Call::BackupApprove(approve)).await.unwrap();
    let Reply::RestoreReady(ready) = new.call(Call::BackupRestore(restore)).await.unwrap() else {
        panic!("a restore")
    };
    assert_eq!(ready.snapshot, saved);
    assert!(new.service.state().restore.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_under_way_stops_reaching_vault_once_only_this_device_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = stand_in(dir.path());
    let switch = |remote| Arc::new(SwitchOff(remote)) as Arc<dyn Pause>;
    let one = computer_with(&dir.path().join("one"), Some(Arc::clone(&cloud)), switch);
    one.to_vault().await.unwrap();
    let error = one.now().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BackupFailed, "{error:?}");
    assert!(
        error.message.contains("Only this device"),
        "{}",
        error.message
    );
    // Nothing reached it: no snapshot there.
    one.remote.store(true, Ordering::SeqCst);
    assert!(one.list(true).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_computer_the_wallet_lets_in_finds_restores_and_goes_on_saving() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Arc::new(StandIn {
        folder: dir.path().join("vault"),
        away: AtomicBool::new(false),
        finds: true,
    });
    let book = account(true, vec![(1, 0)]);
    let one = in_account(&dir.path().join("one"), &cloud, &book, 1);
    // Choosing Vault asks the phone once; saves then find it on their own.
    one.to_vault().await.unwrap();
    let saved = one.now().await.unwrap();
    one.now().await.unwrap();
    let link = Call::BackupWalletLink(WalletLink {});
    one.call(link).await.unwrap();
    drop(one);

    // Computer 1 is lost, though still in the key log; the wallet lets a
    // new one in.
    join_by_wallet(&book, 3);
    let new = in_account(&dir.path().join("new"), &cloud, &book, 3);
    let listed = new.list(true).await.unwrap();
    assert!(listed.contains(&saved), "{listed:?}");
    let restore = Restore {
        wallet: true,
        ..Restore::of(&Destination::Vault {}, &saved).unwrap()
    };
    let Reply::RestoreReady(ready) = new.call(Call::BackupRestore(restore)).await.unwrap() else {
        panic!("a restore")
    };
    assert_eq!(ready.snapshot, saved);

    // Started again as the restored Capsule, it goes on with that backup.
    let new = new.restarted();
    new.to_vault().await.unwrap();
    let again = new.now().await.unwrap();
    assert_eq!(again.backup, saved.backup);
    assert!(again.number > saved.number, "{again:?}");
}
