// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet that has an account brings a new computer into it, and what
//! stops it.

mod computer;

use std::sync::atomic::Ordering;

use broker::Account as _;
use computer::{back, param, signed, Computer, ANA};
use id_eth::EthKey;
use isonomic_proto::account::{AccountKind, ChangeKind, Device, ListDevices};
use isonomic_proto::{Call, ErrorCode, Reply};

async fn devices(computer: &Computer) -> Vec<Device> {
    match computer
        .wire
        .call(Call::AccountDevices(ListDevices {}))
        .await
    {
        Ok(Reply::Devices(devices)) => devices,
        other => panic!("{other:?}"),
    }
}

/// The ID in the key log here.
fn id(computer: &Computer) -> String {
    computer.identity.person_id().unwrap()
}

#[tokio::test]
async fn a_wallet_brings_a_new_computer_into_its_account() {
    let first = Computer::new();
    let second = first.another();
    let wallet = EthKey::from_seed(&[7; 32]);
    let done = first.wallet(&wallet).await.unwrap();
    let unused = id(&second);
    assert_ne!(unused, id(&first));

    let joined = second.wallet(&wallet).await.unwrap();
    assert_eq!(joined.account.address, done.account.address);
    assert_eq!(joined.account.kind, AccountKind::Wallet);
    assert_eq!(id(&second), id(&first));
    let both = devices(&second).await;
    assert_eq!(both.len(), 2);
    assert!(both[0].this && !both[1].this);

    // Out and in again, with nothing added to the log.
    let log = second.log();
    second.sign_out(true).await.unwrap();
    assert_eq!(second.wallet(&wallet).await.unwrap(), joined);
    assert_eq!(second.log(), log);
    // The first computer reads of the second when it signs in again.
    assert_eq!(devices(&first).await.len(), 1);
    first.sign_out(true).await.unwrap();
    first.wallet(&wallet).await.unwrap();
    assert_eq!(first.log(), log);
    assert_eq!(devices(&first).await[1].fingerprint, both[0].fingerprint);
}

#[tokio::test]
async fn the_first_computer_is_told_once_when_another_joins_by_wallet() {
    let first = Computer::new();
    let second = first.another();
    let wallet = EthKey::from_seed(&[7; 32]);
    let account = first.wallet(&wallet).await.unwrap().account;
    let mut changes = first.wire.changes().unwrap();
    assert_eq!(first.wire.catch_up().await, 0, "nothing joined yet");

    second.wallet(&wallet).await.unwrap();
    // The joining computer is not told of itself or of the first.
    let _second_changes = second.wire.changes().unwrap();
    assert_eq!(second.wire.catch_up().await, 0);

    // "Only this device" asks nobody.
    first.network.store(false, Ordering::SeqCst);
    assert_eq!(first.wire.catch_up().await, 0);
    first.network.store(true, Ordering::SeqCst);
    assert_eq!(devices(&first).await.len(), 1, "not looked yet");

    assert_eq!(first.wire.catch_up().await, 1);
    let change = changes.try_recv().unwrap();
    assert_eq!(change.what, ChangeKind::DeviceJoined);
    assert_eq!(change.account.address, account.address);
    assert_eq!(change.account.kind, AccountKind::Wallet);
    let joined = change.device.unwrap();
    let both = devices(&first).await;
    assert_eq!(both.len(), 2);
    assert!(both[0].this && !both[1].this);
    assert_eq!(both[1].fingerprint, joined.fingerprint);
    assert_eq!(first.log(), second.log());
    // Told once.
    assert_eq!(first.wire.catch_up().await, 0);
    assert!(changes.try_recv().is_err());
}

#[tokio::test]
async fn a_wallet_join_is_kept_for_a_window_and_the_keeper_away_changes_nothing() {
    let first = Computer::new();
    let second = first.another();
    let wallet = EthKey::from_seed(&[7; 32]);
    first.wallet(&wallet).await.unwrap();
    second.wallet(&wallet).await.unwrap();

    // The keeper of the logs can't be reached: nothing read, nothing told.
    let log = first.log();
    first.wallets.away.store(true, Ordering::SeqCst);
    let mut changes = first.wire.changes().unwrap();
    assert_eq!(first.wire.catch_up().await, 0);
    assert_eq!(first.log(), log);
    first.wallets.away.store(false, Ordering::SeqCst);

    // No window listening: the log is kept, the join is told later.
    drop(changes);
    assert_eq!(first.wire.catch_up().await, 0);
    assert_eq!(devices(&first).await.len(), 2);
    changes = first.wire.changes().unwrap();
    assert_eq!(first.wire.catch_up().await, 1);
    assert_eq!(changes.try_recv().unwrap().what, ChangeKind::DeviceJoined);
}

#[tokio::test]
async fn a_lost_answer_is_made_good_by_signing_in_again() {
    let first = Computer::new();
    let second = first.another();
    let wallet = EthKey::from_seed(&[7; 32]);
    // The service has the log and nothing is kept here: the person is told
    // to try again, and is in then.
    let before = id(&first);
    let unbound = first.log();
    first.wallets.lose.store(true, Ordering::SeqCst);
    let lost = first.wallet(&wallet).await.unwrap_err();
    assert_eq!(lost.code, ErrorCode::AccountRefused);
    assert_eq!(first.get().await.kind, AccountKind::Local);
    assert_eq!(first.log(), unbound);
    // The service may have it: neither an email nor another wallet goes on
    // from the log here.
    let email = first.email(ANA).await.unwrap_err();
    assert!(email.message.contains("wallet"), "{}", email.message);
    let other = first.wallet(&EthKey::from_seed(&[8; 32])).await;
    assert!(other.unwrap_err().message.contains("another wallet"));
    first.wallet(&wallet).await.unwrap();
    assert_eq!(id(&first), before);

    let own = id(&second);
    first.wallets.lose.store(true, Ordering::SeqCst);
    second.wallet(&wallet).await.unwrap_err();
    assert_eq!(second.get().await.kind, AccountKind::Local);
    assert_eq!(id(&second), own);
    second.wallet(&wallet).await.unwrap();
    assert_eq!(id(&second), id(&first));
    assert_eq!(devices(&second).await.len(), 2, "joined once");
}

#[tokio::test]
async fn with_no_service_only_a_known_wallet_signs_in() {
    let first = Computer::new();
    let second = first.another();
    let wallet = EthKey::from_seed(&[7; 32]);
    let done = first.wallet(&wallet).await.unwrap();
    first.sign_out(true).await.unwrap();
    first.wallets.away.store(true, Ordering::SeqCst);
    // It might have an account elsewhere, so it does not start another.
    let refused = second.wallet(&wallet).await.unwrap_err();
    assert!(refused.message.contains("reached"), "{}", refused.message);
    assert_eq!(second.get().await.kind, AccountKind::Local);
    assert_eq!(first.wallet(&wallet).await.unwrap(), done);
}

#[tokio::test]
async fn the_wrong_words_let_no_computer_in() {
    let first = Computer::new();
    let second = first.another();
    let wallet = EthKey::from_seed(&[7; 32]);
    first.wallet(&wallet).await.unwrap();
    let own = id(&second);
    // The owner message for this computer's own ID, where the account asks
    // for more; and a sign-in's `state` that is not this one's.
    let page = second.page().await;
    let waiting = second.finish(&page);
    back(&page, &[("code", &signed(&page, &wallet))]).await;
    let refused = waiting.await.unwrap().unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    let page = second.page().await;
    assert!(second.accounts.message("other", &wallet.address()).is_err());
    let state = param(&page, "state");
    second.accounts.cancel_page(&page.session);
    assert!(second.accounts.message(&state, &wallet.address()).is_err());
    assert_eq!(id(&second), own);
    assert_eq!(devices(&first).await.len(), 1);
}

#[tokio::test]
async fn an_older_kit_does_not_part_the_account() {
    let first = Computer::new();
    let second = first.another();
    let wallet = EthKey::from_seed(&[7; 32]);
    let _ = id(&first);
    let kit = first.identity.kit_export(true).unwrap();
    first.wallet(&wallet).await.unwrap();
    let words = kit.words.to_vec();
    let restored = second.identity.kit_restore(&kit.document, &words, true);
    assert_eq!(restored.unwrap().id, id(&first));
    let log = second.log();
    let refused = second.wallet(&wallet).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    assert_eq!(second.log(), log);
    first.sign_out(true).await.unwrap();
    first.wallet(&wallet).await.unwrap();
}
