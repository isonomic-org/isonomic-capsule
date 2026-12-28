// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backup calls on made-up Capsules and a folder: settings, saves
//! while the engine runs, two computers in one folder, a restore on a
//! computer another one approved, and the restore put in place at the
//! next start.

mod common;

use std::sync::Arc;

use backup::apply_at_start;
use broker::Backup as _;
use common::{computer, computer_with, disk, fingerprint, in_account, refused, sessions, Computer};
use isonomic_proto::backup::{
    Approve, CancelRestore, Configure, Destination, Every, GetBackup, ListSnapshots, Restore, Work,
};
use isonomic_proto::{Call, ErrorCode, Reply};

#[tokio::test(flavor = "multi_thread")]
async fn settings_are_kept_and_a_save_needs_a_folder_that_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let one = computer(&dir.path().join("one"));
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
    let again = computer(one.paths.root());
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
    let one = Arc::new(computer(&dir.path().join("one")));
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
        wallet: false,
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
    let one = computer(&dir.path().join("one"));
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
    let twin = computer(&copy);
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
async fn a_second_computer_restores_once_another_approves_it_and_puts_it_in_place_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let folder = disk(dir.path());
    // The computer that made the account, and one that joined it today.
    let book = common::account(false);
    book.lock().unwrap().computers = vec![(1, 0, 1_700_000_000), (2, 3, common::NOW)];
    let old = in_account(&dir.path().join("old"), &book, 1);
    old.session("s1");
    std::fs::create_dir_all(old.paths.root().join("blobs")).unwrap();
    std::fs::write(old.paths.root().join("blobs/b"), b"a stored file").unwrap();
    old.to(&folder).await;
    old.now(None).await.unwrap();
    old.session("s2");
    old.now(None).await.unwrap();
    let shown = old.service.state().openers.unwrap();
    assert!(shown.only_this_computer, "the newcomer is not approved yet");
    let other = computer(&dir.path().join("other"));
    other.to(&folder).await;
    other.now(None).await.unwrap();

    let new = in_account(&dir.path().join("new"), &book, 2);
    let list = ListSnapshots {
        folder: Some(folder.display().to_string()),
        vault: false,
    };
    let Reply::Snapshots(listed) = new.call(Call::BackupSnapshots(list)).await.unwrap() else {
        panic!()
    };
    assert_eq!(listed.items.len(), 3);
    assert_eq!(listed.as_of, None, "a folder proves nothing");
    let id = old.last().backup;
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

    let restore = Computer::restore(&folder, &older);
    let asked = refused(
        new.call(Call::BackupRestore(restore.clone())).await,
        ErrorCode::BackupNeedsApproval,
    );
    assert!(asked.message.contains("Computer 1"), "{}", asked.message);
    assert_eq!(asked.wallet, None);
    let unknown = Restore {
        number: 7,
        ..restore.clone()
    };
    refused(
        new.call(Call::BackupRestore(unknown)).await,
        ErrorCode::NotFound,
    );
    // A computer outside the account wrote no list a wrap opens.
    let theirs = Restore {
        backup: other.last().backup,
        ..restore.clone()
    };
    refused(
        new.call(Call::BackupRestore(theirs)).await,
        ErrorCode::BackupLocked,
    );

    // The old computer lets it in, once the person confirms there.
    let approve = |device: String| Call::BackupApprove(Approve { device });
    refused(
        old.call(approve("nobody".into())).await,
        ErrorCode::NotFound,
    );
    refused(
        old.call(approve(fingerprint(1))).await,
        ErrorCode::BadRequest,
    );
    book.lock().unwrap().confirms = false;
    refused(
        old.call(approve(fingerprint(2))).await,
        ErrorCode::AccountRefused,
    );
    book.lock().unwrap().confirms = true;
    let Reply::Backup(approved) = old.call(approve(fingerprint(2))).await.unwrap() else {
        panic!()
    };
    let openers = approved.openers.unwrap();
    assert_eq!(openers.computers.len(), 2);
    assert!(!openers.only_this_computer);
    assert_eq!(
        book.lock().unwrap().asked.last().unwrap(),
        "let Computer 2 open your backups"
    );

    let Reply::RestoreReady(ready) = new
        .call(Call::BackupRestore(restore.clone()))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(ready.snapshot, older);
    assert_eq!(new.service.state().restore, Some(ready.clone()));
    // Thrown away, then fetched again.
    new.call(Call::BackupRestoreCancel(CancelRestore {}))
        .await
        .unwrap();
    assert_eq!(new.service.state().restore, None);
    new.call(Call::BackupRestore(restore)).await.unwrap();

    // The window restarts the engine.
    let (paths, vault) = (new.paths.clone(), Arc::clone(&new.vault));
    drop(new);
    let aside = apply_at_start(&paths, "s").unwrap();
    assert!(aside.unwrap().ends_with("replaced/s"));
    assert_eq!(sessions(&paths), 1, "the older snapshot's");
    assert_eq!(
        std::fs::read(paths.root().join("blobs/b")).unwrap(),
        b"a stored file"
    );
    assert_eq!(apply_at_start(&paths, "t").unwrap(), None);
    let started = computer_with(paths.root(), vault, None);
    assert_eq!(started.service.state().restore, None);
    let get = started.call(Call::BackupGet(GetBackup {})).await.unwrap();
    assert!(matches!(get, Reply::Backup(_)));

    // Now it holds chats: a restore never merges.
    let again = Restore {
        number: 2,
        ..Computer::restore(&folder, &older)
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
    let one = computer(&dir.path().join("one"));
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
    let again = computer_with(one.paths.root(), Arc::clone(&one.vault), None);
    assert_eq!(again.service.state().last.unwrap().number, 2);
    assert_eq!(again.now(None).await.unwrap(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_that_cannot_begin_at_start_is_thrown_away_and_the_start_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("disk");
    std::fs::create_dir_all(&folder).unwrap();
    let book = common::account(false);
    book.lock().unwrap().computers = vec![(1, 0, 1_700_000_000), (2, 3, common::NOW)];
    let old = in_account(&dir.path().join("old"), &book, 1);
    old.session("s1");
    old.to(&folder).await;
    old.now(None).await.unwrap();
    let new = in_account(&dir.path().join("new"), &book, 2);
    let restore = Computer::restore(&folder, &old.last());
    refused(
        new.call(Call::BackupRestore(restore.clone())).await,
        ErrorCode::BackupNeedsApproval,
    );
    let approve = Approve {
        device: fingerprint(2),
    };
    old.call(Call::BackupApprove(approve)).await.unwrap();
    new.call(Call::BackupRestore(restore)).await.unwrap();
    // The registry here can no longer be read, so nothing can move.
    std::fs::write(new.paths.registry_db(), b"not a database").unwrap();
    let paths = new.paths.clone();
    drop(new);
    assert_eq!(apply_at_start(&paths, "s").unwrap(), None);
    assert!(!paths.root().join("restore").exists());
    assert!(!paths.root().join("backup/restore.json").exists());
}
