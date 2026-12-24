// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a wallet whose account is on a chain. The page is the
//! identity library's own, over HTTP on 127.0.0.1; the chain is made up.

mod computer;

use std::sync::atomic::Ordering;
use std::time::Duration;

use broker::Account as _;
use computer::made_up::{connect, hand_over, post, MadeUp};
use computer::{hex, Computer, ANA};
use id_eth::EthKey;
use isonomic_proto::account::{
    AccountChange, AccountKind, ChangeKind, Device, ListDevices, SignInPage, SignInSession,
    SignedIn,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use serde_json::json;

fn wallet(seed: u8) -> EthKey {
    EthKey::from_seed(&[seed; 32])
}

/// Sign in, with a signature if the engine asks for one.
async fn sign_in(computer: &Computer, wallet: &EthKey) -> (Result<SignedIn, WireError>, bool) {
    let page = computer.page().await;
    let waiting = computer.finish(&page);
    let asked = connect(&page, wallet).await;
    let signs = asked["signed_in"] != true;
    if signs {
        assert_eq!(
            hand_over(&page, wallet, &asked).await,
            json!({"signed_in": true})
        );
    }
    (waiting.await.unwrap(), signs)
}

async fn devices(computer: &Computer) -> Vec<Device> {
    let call = Call::AccountDevices(ListDevices {});
    match computer.wire.call(call).await {
        Ok(Reply::Devices(devices)) => devices,
        other => panic!("{other:?}"),
    }
}

fn kept(computer: &Computer) -> serde_json::Value {
    let text = std::fs::read(computer.dir.path().join("account/wallet.json")).unwrap();
    serde_json::from_slice(&text).unwrap()
}

#[tokio::test]
async fn a_wallet_signs_in_and_out_and_in_again_on_two_computers() {
    let chain = MadeUp::default();
    let first = Computer::on_chain(&chain);
    let mut changes = first.wire.changes().unwrap();
    let log = {
        first.identity.person_id().unwrap();
        first.log()
    };
    let (done, signed) = sign_in(&first, &wallet(1)).await;
    let done = done.unwrap();
    assert!(signed);
    assert_eq!(done.account.kind, AccountKind::Wallet);
    assert_eq!(done.account.address, hex(&wallet(1).address()));
    assert_eq!(first.get().await, done.account);
    let AccountChange { what, account, .. } = changes.recv().await.unwrap();
    assert_eq!(
        (what, account),
        (ChangeKind::SignedIn, done.account.clone())
    );
    // The ID here is not touched.
    assert_eq!(first.log(), log);

    let out = first.sign_out(true).await.unwrap();
    assert_eq!(out.kind, AccountKind::Local);
    // The chain has this computer already.
    let (again, signed) = sign_in(&first, &wallet(1)).await;
    assert_eq!((again.unwrap(), signed), (done.clone(), false));

    let second = Computer::on_chain(&chain);
    let (joined, signed) = sign_in(&second, &wallet(1)).await;
    assert!(signed);
    assert_eq!(joined.unwrap().account.address, done.account.address);
    let both = devices(&second).await;
    assert_eq!(both.len(), 2);
    assert!(both[0].this && !both[1].this);
    // The first reads of it from the chain, and keeps it for when the chain
    // does not answer or the network is off.
    assert_eq!(devices(&first).await.len(), 2);
    chain.0.away.store(true, Ordering::SeqCst);
    assert_eq!(devices(&first).await.len(), 2);
    first.network.store(false, Ordering::SeqCst);
    assert_eq!(devices(&first).await[1].fingerprint, both[0].fingerprint);
}

#[tokio::test]
async fn only_the_same_wallet_signs_in_again_and_no_email() {
    let computer = Computer::on_chain(&MadeUp::default());
    sign_in(&computer, &wallet(1)).await.0.unwrap();
    assert_eq!(
        computer.email(ANA).await.unwrap_err().code,
        ErrorCode::AccountRefused
    );
    computer.sign_out(true).await.unwrap();
    let email = computer.email(ANA).await.unwrap_err();
    assert!(email.message.contains("wallet"), "{}", email.message);
    let page = computer.page().await;
    let other = connect(&page, &wallet(2)).await;
    let why = other["why"].as_str().unwrap();
    assert!(why.contains(&hex(&wallet(1).address())), "{why}");
    // The same page still takes the right one.
    assert_eq!(connect(&page, &wallet(1)).await["signed_in"], true);
}

#[tokio::test]
async fn an_email_account_takes_no_wallet() {
    let computer = Computer::on_chain(&MadeUp::default());
    computer.email(ANA).await.unwrap();
    computer.sign_out(true).await.unwrap();
    let page = computer.page().await;
    let said = connect(&page, &wallet(1)).await;
    assert!(said["why"].as_str().unwrap().contains("email"), "{said}");
}

#[tokio::test]
async fn a_computer_with_app_data_joins_no_other_computer() {
    let chain = MadeUp::default();
    let first = Computer::on_chain(&chain);
    sign_in(&first, &wallet(1)).await.0.unwrap();
    let second = Computer::on_chain(&chain);
    second.identity.person_id().unwrap();
    std::fs::write(second.dir.path().join("registry.db"), "not a database").unwrap();
    let page = second.page().await;
    assert_eq!(connect(&page, &wallet(1)).await["error"], "failed");
    // It may start an account of its own.
    assert_eq!(connect(&page, &wallet(2)).await["first"], true);

    // Nor one that came into use while the wallet was asking.
    let third = Computer::on_chain(&chain);
    let page = third.page().await;
    let asked = connect(&page, &wallet(1)).await;
    std::fs::write(third.dir.path().join("registry.db"), "not a database").unwrap();
    let said = hand_over(&page, &wallet(1), &asked).await;
    assert_eq!(said["error"], "failed");
    assert_eq!(devices(&first).await.len(), 1);
}

#[tokio::test]
async fn a_computer_that_lost_its_keys_is_a_new_one_of_the_same_wallet() {
    let chain = MadeUp::default();
    let computer = Computer::on_chain(&chain);
    sign_in(&computer, &wallet(1)).await.0.unwrap();
    computer.sign_out(true).await.unwrap();
    // As if the key store had made another encryption key since.
    let mut lost = kept(&computer);
    lost["encryption"] = lost["rotation"].clone();
    let folder = computer.dir.path().join("account");
    std::fs::write(folder.join("wallet.json"), lost.to_string()).unwrap();
    let page = computer.page().await;
    assert_eq!(connect(&page, &wallet(2)).await["error"], "failed");
    let (done, signed) = sign_in(&computer, &wallet(1)).await;
    assert!(done.is_ok() && signed);
    assert_eq!(kept(&computer)["set"], 2);
    assert!(folder.join("wallet-replaced-1.json").exists());
    assert_eq!(devices(&computer).await.len(), 2);
}

/// A page whose signature the chain took, with the answer lost.
async fn lost(computer: &Computer, chain: &MadeUp) -> SignInPage {
    chain.0.forgets.store(true, Ordering::SeqCst);
    let page = computer.page().await;
    let asked = connect(&page, &wallet(1)).await;
    let lost = hand_over(&page, &wallet(1), &asked).await;
    assert_eq!(lost["error"], "not_known");
    page
}

async fn cancel(computer: &Computer, page: &SignInPage) {
    let session = page.session.clone();
    let call = Call::AccountSignInCancel(SignInSession { session });
    computer.wire.call(call).await.unwrap();
}

#[tokio::test]
async fn a_lost_answer_is_found_out_with_the_same_wallet() {
    let chain = MadeUp::default();
    let computer = Computer::on_chain(&chain);
    let page = lost(&computer, &chain).await;
    let waiting = computer.finish(&page);
    // The chain is gone too. The person stops there, and is told.
    chain.0.away.store(true, Ordering::SeqCst);
    tokio::task::yield_now().await;
    cancel(&computer, &page).await;
    let ended = waiting.await.unwrap().unwrap_err();
    assert!(ended.message.contains("same wallet"), "{}", ended.message);
    assert_eq!(computer.get().await.kind, AccountKind::Local);
    chain.0.away.store(false, Ordering::SeqCst);
    // An email or another wallet has to wait.
    assert!(computer.email(ANA).await.is_err());
    let page = computer.page().await;
    assert_eq!(connect(&page, &wallet(2)).await["error"], "failed");
    let (done, signed) = sign_in(&computer, &wallet(1)).await;
    assert!(done.is_ok() && !signed);
}

#[tokio::test]
async fn cancelling_after_a_lost_answer_keeps_what_the_chain_took() {
    let chain = MadeUp::default();
    let computer = Computer::on_chain(&chain);
    let page = lost(&computer, &chain).await;
    let waiting = computer.finish(&page);
    tokio::task::yield_now().await;
    cancel(&computer, &page).await;
    assert!(waiting.await.unwrap().is_ok());
    assert_eq!(computer.get().await.kind, AccountKind::Wallet);
}

#[tokio::test]
async fn a_refusal_leaves_the_computer_free_and_the_page_open() {
    let chain = MadeUp::default();
    let computer = Computer::on_chain(&chain);
    chain.0.fails.store(true, Ordering::SeqCst);
    let page = computer.page().await;
    let waiting = computer.finish(&page);
    let asked = connect(&page, &wallet(1)).await;
    let said = hand_over(&page, &wallet(1), &asked).await;
    assert_eq!(said, json!({"error": "failed", "why": "no money"}));
    assert!(kept(&computer)["wallet"].is_null());
    let asked = connect(&page, &wallet(2)).await;
    hand_over(&page, &wallet(2), &asked).await;
    let done = waiting.await.unwrap().unwrap();
    assert_eq!(done.wallet, hex(&wallet(2).address()));
}

#[tokio::test]
async fn cancelling_ends_it_on_either_side() {
    let computer = Computer::on_chain(&MadeUp::default());
    let page = computer.page().await;
    let waiting = computer.finish(&page);
    assert_eq!(post(&page, "cancel", json!({})).await, json!({}));
    assert_eq!(
        waiting.await.unwrap().unwrap_err().code,
        ErrorCode::SignInDeclined
    );

    let page = computer.page().await;
    let waiting = computer.finish(&page);
    let asked = connect(&page, &wallet(1)).await;
    // A sign-in replaced by a newer one is over: nothing is signed there.
    let newer = computer.page().await;
    assert_eq!(
        waiting.await.unwrap().unwrap_err().code,
        ErrorCode::SignInDeclined
    );
    let late = hand_over(&page, &wallet(1), &asked).await;
    assert!(late["error"].is_string(), "{late}");
    assert!(kept(&computer)["wallet"].is_null());
    assert!(connect(&newer, &wallet(1)).await["typed_data"].is_string());
}

#[tokio::test]
async fn what_the_chain_takes_counts_though_cancelled_meanwhile() {
    let chain = MadeUp::default();
    let computer = Computer::on_chain(&chain);
    let page = computer.page().await;
    let waiting = computer.finish(&page);
    let asked = connect(&page, &wallet(1)).await;
    chain.0.slow.store(true, Ordering::SeqCst);
    let sent = {
        let page = page.clone();
        tokio::spawn(async move { hand_over(&page, &wallet(1), &asked).await })
    };
    while !chain.0.asked.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cancel(&computer, &page).await;
    chain.0.slow.store(false, Ordering::SeqCst);
    assert_eq!(sent.await.unwrap()["signed_in"], true);
    assert!(waiting.await.unwrap().is_ok());
    assert_eq!(computer.get().await.kind, AccountKind::Wallet);
}

#[tokio::test]
async fn only_this_device_ends_it() {
    let computer = Computer::on_chain(&MadeUp::default());
    let page = computer.page().await;
    let waiting = computer.finish(&page);
    computer.network.store(false, Ordering::SeqCst);
    let ended = waiting.await.unwrap().unwrap_err();
    assert_eq!(ended.code, ErrorCode::RemoteDisabled);
}

#[tokio::test]
async fn no_chain_is_said_in_words() {
    let chain = MadeUp::default();
    let computer = Computer::on_chain(&chain);
    chain.0.away.store(true, Ordering::SeqCst);
    let begun = computer.accounts.begin().await.unwrap_err().to_string();
    assert!(begun.contains("test chain"), "{begun}");
}
