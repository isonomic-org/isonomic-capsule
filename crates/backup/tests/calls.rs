// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backup calls on made-up Capsules and a folder: settings, saves
//! while the engine runs, two computers in one folder, a restore that
//! needs the recovery kit, and the restore put in place at the next start.

use std::path::Path;
use std::sync::Arc;

use backup::{apply_at_start, BackupService, BoxFuture, Options, Pause, Seal, Still};
use broker::Backup as _;
use capsule_core::{CapsulePaths, ManualClock};
use isonomic_proto::backup::{
    BackUpNow, CancelRestore, Configure, Destination, Every, GetBackup, ListSnapshots, Restore,
    Work,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use rusqlite::Connection;
use tokio::sync::{Notify, Semaphore};
use zeroize::Zeroizing;

/// The person's kit, as the engine's identity would give it.
struct Kit(Option<(String, [u8; 32])>);

impl Seal for Kit {
    fn current(&self) -> Option<(String, Zeroizing<[u8; 32]>)> {
        self.0.clone().map(|(kit, key)| (kit, Zeroizing::new(key)))
    }
    fn of(&self, kit: &str) -> Option<Zeroizing<[u8; 32]>> {
        let (held, key) = self.0.as_ref()?;
        (held == kit).then(|| Zeroizing::new(*key))
    }
}

/// Stops nothing, but can hold a save at its pause and counts resumes.
struct Held {
    paused: Notify,
    go: Semaphore,
    hold: std::sync::atomic::AtomicBool,
    resumed: std::sync::atomic::AtomicU32,
}

impl Default for Held {
    fn default() -> Self {
        Self {
            paused: Notify::new(),
            go: Semaphore::new(0),
            hold: Default::default(),
            resumed: Default::default(),
        }
    }
}

impl Pause for Held {
    fn still(&self, work: Still) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            if self.hold.load(std::sync::atomic::Ordering::SeqCst) {
                self.paused.notify_one();
                self.go.acquire().await.unwrap().forget();
            }
            tokio::task::spawn_blocking(work).await.unwrap();
            self.resumed
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
    }
}

struct Computer {
    paths: CapsulePaths,
    service: BackupService,
    pause: Arc<Held>,
    vault: Arc<dyn vault::Vault>,
}

fn kit() -> Kit {
    Kit(Some(("kit0123456789abc".into(), [4; 32])))
}

fn computer(root: &Path, seal: Kit) -> Computer {
    computer_with(root, seal, Arc::new(vault::MemoryVault::default()))
}

/// With the key store `vault`: the computer's own, kept across a restart.
fn computer_with(root: &Path, seal: Kit, vault: Arc<dyn vault::Vault>) -> Computer {
    let paths = CapsulePaths::new(root);
    let capsule_id = capsule_core::format::open(&paths, "0.9.0")
        .unwrap()
        .capsule_id;
    drop(registry::Store::open(&paths.registry_db()).unwrap());
    let pause = Arc::new(Held::default());
    let service = BackupService::new(Options {
        paths: paths.clone(),
        capsule_id,
        engine: "0.9.0".into(),
        vault: Arc::clone(&vault),
        seal: Arc::new(seal),
        pause: Arc::clone(&pause) as Arc<dyn Pause>,
        clock: Arc::new(ManualClock::at(1_800_000_000)),
        cloud: None,
        remote: Arc::new(|| true),
    });
    Computer {
        paths,
        service,
        pause,
        vault,
    }
}

fn sessions(paths: &CapsulePaths) -> i64 {
    let conn = Connection::open(paths.registry_db()).unwrap();
    conn.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap()
}

impl Computer {
    async fn call(&self, call: Call) -> Result<Reply, WireError> {
        self.service.call(call).await
    }

    fn session(&self, id: &str) {
        let conn = Connection::open(self.paths.registry_db()).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, app, meta) VALUES (?1, 'chat', '{}')",
            [id],
        )
        .unwrap();
    }

    async fn to(&self, folder: &Path) {
        let change = Configure {
            destination: Some(Destination::Folder {
                path: folder.display().to_string(),
            }),
            ..Configure::default()
        };
        self.call(Call::BackupConfigure(change)).await.unwrap();
    }

    async fn now(&self, after: Option<u64>) -> Result<u64, WireError> {
        match self.call(Call::BackupNow(BackUpNow { after })).await? {
            Reply::Snapshot(s) => Ok(s.number),
            other => panic!("{other:?}"),
        }
    }
}

fn refused(answer: Result<impl std::fmt::Debug, WireError>, code: ErrorCode) -> WireError {
    let error = answer.expect_err("refused");
    assert_eq!(error.code, code, "{error:?}");
    error
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_are_kept_and_a_save_needs_a_folder_that_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let one = computer(&dir.path().join("one"), kit());
    let state = one.service.state();
    assert_eq!((state.destination, state.automatic), (None, false));
    let on = Configure {
        automatic: Some(true),
        ..Configure::default()
    };
    refused(
        one.call(Call::BackupConfigure(on.clone())).await,
        ErrorCode::BackupNoDestination,
    );
    refused(one.now(None).await, ErrorCode::BackupNoDestination);

    let folder = dir.path().join("disk");
    one.to(&folder).await;
    one.call(Call::BackupConfigure(Configure {
        every: Some(Every::Weekly),
        ..on
    }))
    .await
    .unwrap();
    let state = one.service.state();
    assert!(state.automatic && state.every == Every::Weekly);
    assert_eq!(state.next_at, Some(1_800_000_000), "the first at once");

    // The disk is not plugged in.
    let error = refused(one.now(None).await, ErrorCode::BackupUnreachable);
    let problem = one.service.state().problem.unwrap();
    assert_eq!((problem.code, problem.message), (error.code, error.message));
    assert_eq!(
        one.service.state().next_at,
        Some(1_800_000_000 + 15 * 60),
        "tried again a while later"
    );

    std::fs::create_dir_all(&folder).unwrap();
    one.session("s1");
    let mut changes = one.service.changes().unwrap();
    assert_eq!(one.now(None).await.unwrap(), 1);
    let state = one.service.state();
    assert_eq!(state.problem, None);
    assert_eq!(state.last.unwrap().number, 1);
    assert_eq!(state.next_at, Some(1_800_000_000 + 7 * 86_400));
    let first = changes.recv().await.unwrap();
    assert_eq!(first.running.as_ref().unwrap().what, Work::Saving);
    let mut last = first;
    while let Ok(change) = changes.try_recv() {
        last = change;
    }
    assert!(last.running.is_none() && last.last.is_some());
    assert_eq!(
        one.pause.resumed.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    // Read again at the next start.
    let again = computer(one.paths.root(), kit());
    let kept = again.service.state();
    assert_eq!(kept.last.unwrap().number, 1);
    assert!(kept.automatic);

    // Another folder starts afresh.
    again.to(&dir.path().join("other")).await;
    assert_eq!(again.service.state().last, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn while_a_save_runs_another_save_a_restore_or_a_move_waits_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let one = Arc::new(computer(&dir.path().join("one"), kit()));
    let folder = dir.path().join("disk");
    std::fs::create_dir_all(&folder).unwrap();
    one.to(&folder).await;
    one.pause
        .hold
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let paused = one.pause.paused.notified();
    let saving = {
        let one = Arc::clone(&one);
        tokio::spawn(async move { one.now(None).await })
    };
    paused.await;
    assert_eq!(one.service.state().running.unwrap().what, Work::Saving);
    refused(one.now(None).await, ErrorCode::BackupRunning);
    refused(
        one.call(Call::BackupRestoreCancel(CancelRestore {})).await,
        ErrorCode::BackupRunning,
    );
    let restore = Restore {
        folder: Some(folder.display().to_string()),
        vault: false,
        backup: "c0".into(),
        number: 1,
    };
    refused(
        one.call(Call::BackupRestore(restore)).await,
        ErrorCode::BackupRunning,
    );
    let elsewhere = Configure {
        destination: Some(Destination::Folder {
            path: "/elsewhere".into(),
        }),
        ..Configure::default()
    };
    refused(
        one.call(Call::BackupConfigure(elsewhere)).await,
        ErrorCode::BackupRunning,
    );
    // The same settings again change nothing and are answered.
    one.call(Call::BackupConfigure(Configure::default()))
        .await
        .unwrap();
    one.pause.go.add_permits(1);
    assert_eq!(saving.await.unwrap().unwrap(), 1);
    assert!(one.service.state().running.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_computers_in_one_folder_never_write_over_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("disk");
    std::fs::create_dir_all(&folder).unwrap();
    let one = computer(&dir.path().join("one"), kit());
    one.to(&folder).await;
    assert_eq!(one.now(None).await.unwrap(), 1);

    // The same Capsule on another computer, its settings and key with it:
    // as a copy of the disk would be.
    let copy = dir.path().join("copy");
    std::process::Command::new("cp")
        .args([
            "-a",
            &one.paths.root().display().to_string(),
            &copy.display().to_string(),
        ])
        .status()
        .unwrap();
    let id = one.service.state().last.unwrap().backup;
    let twin = computer(&copy, kit());
    let note = std::fs::read(folder.join("notes").join(&id)).unwrap();
    assert!(
        !note.is_empty(),
        "the key's sealed copy is beside the snapshots"
    );
    // The twin has no key of its own: its first save makes one, and it
    // cannot reuse the packs; that is not what is tested here.
    assert_eq!(twin.now(None).await.unwrap(), 2);

    let error = refused(one.now(None).await, ErrorCode::BackupConflict);
    let theirs = error.snapshot.expect("the other snapshot");
    assert_eq!((theirs.backup.as_str(), theirs.number), (id.as_str(), 2));
    assert_eq!(
        one.service.state().problem.unwrap().code,
        ErrorCode::BackupConflict
    );
    assert_eq!(one.now(Some(theirs.number)).await.unwrap(), 3);
    refused(one.now(Some(9)).await, ErrorCode::NotFound);

    std::fs::remove_file(folder.join("heads").join(&id).join("3.json")).unwrap();
    refused(one.now(None).await, ErrorCode::BackupWentBack);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_computer_lists_the_folder_restores_with_the_kit_and_puts_it_in_place_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("disk");
    std::fs::create_dir_all(&folder).unwrap();
    let old = computer(&dir.path().join("old"), kit());
    old.session("s1");
    std::fs::create_dir_all(old.paths.root().join("blobs")).unwrap();
    std::fs::write(old.paths.root().join("blobs/b"), b"a stored file").unwrap();
    old.to(&folder).await;
    old.now(None).await.unwrap();
    old.session("s2");
    old.now(None).await.unwrap();
    let other = computer(&dir.path().join("other"), Kit(None));
    other.to(&folder).await;
    other.now(None).await.unwrap();

    let new = computer(&dir.path().join("new"), Kit(None));
    let list = ListSnapshots {
        folder: Some(folder.display().to_string()),
        vault: false,
    };
    let Reply::Snapshots(listed) = new.call(Call::BackupSnapshots(list)).await.unwrap() else {
        panic!()
    };
    assert_eq!(listed.items.len(), 3);
    assert_eq!(listed.as_of, None, "a folder proves nothing");
    let id = old.service.state().last.unwrap().backup;
    let older = listed
        .items
        .iter()
        .find(|s| s.backup == id && s.number == 1)
        .unwrap()
        .clone();
    // Its own list is empty until it has a destination.
    let own = ListSnapshots::default();
    let Reply::Snapshots(none) = new.call(Call::BackupSnapshots(own)).await.unwrap() else {
        panic!()
    };
    assert!(none.items.is_empty());
    let missing = ListSnapshots {
        folder: Some("/not/plugged/in".into()),
        vault: false,
    };
    refused(
        new.call(Call::BackupSnapshots(missing)).await,
        ErrorCode::BackupUnreachable,
    );

    let restore = Restore {
        folder: Some(folder.display().to_string()),
        vault: false,
        backup: older.backup.clone(),
        number: older.number,
    };
    refused(
        new.call(Call::BackupRestore(restore.clone())).await,
        ErrorCode::BackupKeyMissing,
    );
    let unknown = Restore {
        number: 7,
        ..restore.clone()
    };
    refused(
        new.call(Call::BackupRestore(unknown)).await,
        ErrorCode::NotFound,
    );
    // A computer whose kit was never left beside its snapshots.
    let theirs = Restore {
        backup: other.service.state().last.unwrap().backup,
        ..restore.clone()
    };
    let with_kit = computer(&dir.path().join("new"), kit());
    refused(
        with_kit.call(Call::BackupRestore(theirs)).await,
        ErrorCode::BackupKeyMissing,
    );

    // The kit restored on the new computer.
    let Reply::RestoreReady(ready) = with_kit
        .call(Call::BackupRestore(restore.clone()))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(ready.snapshot, older);
    assert_eq!(with_kit.service.state().restore, Some(ready.clone()));
    // Thrown away, then fetched again.
    with_kit
        .call(Call::BackupRestoreCancel(CancelRestore {}))
        .await
        .unwrap();
    assert_eq!(with_kit.service.state().restore, None);
    with_kit.call(Call::BackupRestore(restore)).await.unwrap();

    // The window restarts the engine.
    let paths = with_kit.paths.clone();
    drop(with_kit);
    let aside = apply_at_start(&paths, "s").unwrap();
    assert!(aside.unwrap().ends_with("replaced/s"));
    assert_eq!(sessions(&paths), 1, "the older snapshot's");
    assert_eq!(
        std::fs::read(paths.root().join("blobs/b")).unwrap(),
        b"a stored file"
    );
    assert_eq!(apply_at_start(&paths, "t").unwrap(), None);
    let started = computer(paths.root(), kit());
    assert_eq!(started.service.state().restore, None);
    let get = started.call(Call::BackupGet(GetBackup {})).await.unwrap();
    assert!(matches!(get, Reply::Backup(_)));

    // Now it holds chats: a restore never merges.
    let again = Restore {
        folder: Some(folder.display().to_string()),
        vault: false,
        backup: id,
        number: 2,
    };
    refused(
        started.call(Call::BackupRestore(again)).await,
        ErrorCode::BackupNotFresh,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_whose_answer_was_lost_or_a_folder_chosen_again_goes_on_from_its_own_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("disk");
    std::fs::create_dir_all(&folder).unwrap();
    let one = computer(&dir.path().join("one"), kit());
    one.to(&folder).await;
    assert_eq!(one.now(None).await.unwrap(), 1);
    // Elsewhere and back: the folder's snapshot is this Capsule's own.
    one.to(&dir.path().join("other")).await;
    one.to(&folder).await;
    assert_eq!(one.service.state().last, None);
    assert_eq!(one.now(None).await.unwrap(), 2);

    // The engine stopped as the head was written: the settings never
    // heard of snapshot 3.
    let settings = one.paths.root().join("backup/settings.json");
    let before = std::fs::read(&settings).unwrap();
    assert_eq!(one.now(None).await.unwrap(), 3);
    std::fs::write(&settings, before).unwrap();
    let again = computer_with(one.paths.root(), kit(), Arc::clone(&one.vault));
    assert_eq!(again.service.state().last.unwrap().number, 2);
    assert_eq!(again.now(None).await.unwrap(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_that_cannot_begin_at_start_is_thrown_away_and_the_start_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("disk");
    std::fs::create_dir_all(&folder).unwrap();
    let old = computer(&dir.path().join("old"), kit());
    old.session("s1");
    old.to(&folder).await;
    old.now(None).await.unwrap();
    let new = computer(&dir.path().join("new"), kit());
    let restore = Restore {
        folder: Some(folder.display().to_string()),
        vault: false,
        backup: old.service.state().last.unwrap().backup,
        number: 1,
    };
    new.call(Call::BackupRestore(restore)).await.unwrap();
    // The registry here can no longer be read, so nothing can move.
    std::fs::write(new.paths.registry_db(), b"not a database").unwrap();
    let paths = new.paths.clone();
    drop(new);
    assert_eq!(apply_at_start(&paths, "s").unwrap(), None);
    assert!(!paths.root().join("restore").exists());
    assert!(!paths.root().join("backup/restore.json").exists());
}
