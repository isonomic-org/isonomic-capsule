// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who can open a backup once the computer that made it is gone: the owner
//! phone wallet while that computer is lost but still in the account,
//! nobody once it is removed from an account with no wallet, and never a
//! computer on probation by itself.

mod common;

use common::{disk, fingerprint, in_account, refused, Computer, Shared, Wallet, NOW};
use isonomic_proto::backup::{Approve, Restore, Snapshot, WalletLink};
use isonomic_proto::{Call, ErrorCode, Reply};

/// When the computer that made the account joined it.
const LONG_AGO: u64 = 1_700_000_000;

fn link() -> Call {
    Call::BackupWalletLink(WalletLink {})
}

/// An account whose first computer, seed 1, saved once to `folder`.
async fn saved(root: &std::path::Path, owned: bool) -> (Shared, Computer, Snapshot) {
    let book = common::account(owned);
    book.lock().unwrap().computers = vec![(1, 0, LONG_AGO)];
    let old = in_account(&root.join("old"), &book, 1);
    old.session("s1");
    old.to(&disk(root)).await;
    old.now(None).await.unwrap();
    let last = old.last();
    (book, old, last)
}

/// A new computer, seed 3, joined today, with every older one lost but
/// still in the account.
fn a_new_one(book: &Shared) {
    book.lock().unwrap().computers.push((3, 5, NOW));
}

/// Every computer of `book` removed but a new one, seed 3, joined today.
fn only_a_new_one(book: &Shared) {
    book.lock().unwrap().computers = vec![(3, 5, NOW)];
}

fn sign_as(book: &Shared, wallet: Wallet) {
    book.lock().unwrap().wallet = wallet;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_computer_with_every_old_one_lost_restores_with_the_phone_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let (book, old, snapshot) = saved(dir.path(), true).await;
    let shown = old.service.state().openers.unwrap();
    assert!(shown.only_this_computer && shown.wallet.is_none());

    // The wallet must be the owner's, a plain one, and sign the same twice.
    for (wallet, code) in [
        (Wallet::Other, ErrorCode::BackupWalletMismatch),
        (Wallet::Contract, ErrorCode::BackupWalletUnsupported),
        (Wallet::Unsteady, ErrorCode::BackupWalletUnsupported),
    ] {
        sign_as(&book, wallet);
        refused(old.call(link()).await, code);
    }
    assert!(old.service.state().openers.unwrap().wallet.is_none());
    sign_as(&book, Wallet::Owner);
    let Reply::Backup(linked) = old.call(link()).await.unwrap() else {
        panic!()
    };
    let openers = linked.openers.unwrap();
    assert_eq!(openers.wallet.map(|w| w.key), Some(1));
    assert!(!openers.only_this_computer);
    assert_eq!(linked.signing, None, "the phone is let go");

    a_new_one(&book);
    drop(old);
    let new = in_account(&dir.path().join("new"), &book, 3);
    let restore = Computer::restore(&disk(dir.path()), &snapshot);
    let asked = refused(
        new.call(Call::BackupRestore(restore.clone())).await,
        ErrorCode::BackupNeedsApproval,
    );
    assert!(
        asked.wallet.is_some(),
        "or the wallet, with its address to show"
    );

    let with_wallet = Restore {
        wallet: true,
        ..restore
    };
    for (wallet, code) in [
        (Wallet::Other, ErrorCode::BackupWalletMismatch),
        (Wallet::Contract, ErrorCode::BackupWalletUnsupported),
    ] {
        sign_as(&book, wallet);
        refused(
            new.call(Call::BackupRestore(with_wallet.clone())).await,
            code,
        );
    }
    sign_as(&book, Wallet::Owner);
    let Reply::RestoreReady(ready) = new.call(Call::BackupRestore(with_wallet)).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(ready.snapshot, snapshot);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_with_no_wallet_says_its_backup_is_locked_and_saves_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let (book, old, snapshot) = saved(dir.path(), false).await;
    refused(old.call(link()).await, ErrorCode::BackupWalletUnsupported);

    only_a_new_one(&book);
    let new = in_account(&dir.path().join("new"), &book, 3);
    let folder = disk(dir.path());
    let restore = Computer::restore(&folder, &snapshot);
    let locked = refused(
        new.call(Call::BackupRestore(restore.clone())).await,
        ErrorCode::BackupLocked,
    );
    assert_eq!(locked.wallet, None);
    let with_wallet = Restore {
        wallet: true,
        ..restore
    };
    refused(
        new.call(Call::BackupRestore(with_wallet)).await,
        ErrorCode::BackupLocked,
    );

    // It starts a backup of its own beside the locked one.
    new.to(&folder).await;
    assert_eq!(new.now(None).await.unwrap(), 1);
    assert_ne!(new.last().backup, snapshot.backup);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_on_probation_adds_no_wallet_and_opens_nothing_until_approved() {
    let dir = tempfile::tempdir().unwrap();
    let (book, old, snapshot) = saved(dir.path(), true).await;
    old.call(link()).await.unwrap();
    book.lock().unwrap().computers.push((2, 3, NOW));
    let new = in_account(&dir.path().join("new"), &book, 2);

    refused(new.call(link()).await, ErrorCode::AccountRefused);
    let approve = |seed| {
        Call::BackupApprove(Approve {
            device: fingerprint(seed),
        })
    };
    refused(new.call(approve(1)).await, ErrorCode::AccountRefused);
    assert!(book.lock().unwrap().asked.is_empty(), "nothing was asked");

    let restore = Computer::restore(&disk(dir.path()), &snapshot);
    let asked = refused(
        new.call(Call::BackupRestore(restore.clone())).await,
        ErrorCode::BackupNeedsApproval,
    );
    assert!(asked.message.contains("Computer 1"), "{}", asked.message);
    assert!(asked.wallet.is_some(), "the wallet can open it too");

    old.call(approve(2)).await.unwrap();
    let ready = new.call(Call::BackupRestore(restore)).await.unwrap();
    assert!(matches!(ready, Reply::RestoreReady(_)));
}
