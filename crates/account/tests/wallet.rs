// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a wallet and signing out, through the calls the window
//! makes. The page is a stand-in: these tests answer in its place, over
//! HTTP on 127.0.0.1. No key store, no clock but one set by hand.

mod computer;

use std::sync::atomic::Ordering;

use broker::Account as _;
use computer::{back, hex, param, signed, Computer, ANA, BEN, NOW};
use id_eth::EthKey;
use isonomic_proto::account::{
    AccountKind, ChangeKind, GetMethods, GetPasskey, ListDevices, SignInBegin, SignInMethod,
    SignInPage, SignInSession, SignedIn,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use reqwest::Url;

#[tokio::test]
async fn a_wallet_signs_in_out_and_in_again_with_no_kit() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    let local = computer.get().await;
    let mut changes = computer.wire.changes().unwrap();

    let page = computer.page().await;
    assert_eq!(page.expires_at, NOW as u64 + 600);
    assert_eq!(param(&page, "show"), page.code);
    assert!(page.code.len() == 9 && page.code.as_bytes()[4] == b'-');
    computer.finish(&page).abort();

    let done = computer.wallet(&wallet).await.unwrap();
    assert_eq!(done.method, SignInMethod::Wallet);
    assert_eq!(
        (&done.wallet, &done.email),
        (&hex(&wallet.address()), &None)
    );
    assert_eq!(done.account.kind, AccountKind::Wallet);
    assert_eq!(done.account.address, done.wallet);
    assert_eq!(computer.get().await, done.account);
    let change = changes.try_recv().unwrap();
    assert_eq!(
        (change.what, &change.account),
        (ChangeKind::SignedIn, &done.account)
    );
    let Ok(Reply::SignInMethods(methods)) = computer
        .wire
        .call(Call::AccountMethods(GetMethods {}))
        .await
    else {
        panic!("the methods");
    };
    assert_eq!(methods.wallet.as_ref(), Some(&done.wallet));
    assert!(!methods.managed && !methods.strict);
    let devices = computer.wire.call(Call::AccountDevices(ListDevices {}));
    let Ok(Reply::Devices(devices)) = devices.await else {
        panic!("the computers");
    };
    assert!(devices.len() == 1 && devices[0].this);
    let passkey = computer.wire.call(Call::AccountPasskey(GetPasskey {}));
    assert!(matches!(passkey.await, Ok(Reply::Passkey(p)) if !p.set_up));

    let log = computer.log();
    // Deleting the data is not offered yet, and says so.
    let refused = computer.sign_out(false).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    assert_eq!(computer.sign_out(true).await.unwrap(), local);
    assert_eq!(changes.try_recv().unwrap().what, ChangeKind::SignedOut);
    assert_eq!(computer.get().await, local);
    let twice = computer.sign_out(true).await.unwrap_err();
    assert_eq!(twice.code, ErrorCode::AccountRefused);

    // Neither another wallet nor an email takes the ID over.
    let other = computer.wallet(&EthKey::from_seed(&[8; 32])).await;
    assert_eq!(other.unwrap_err().code, ErrorCode::AccountRefused);
    let email = computer.email(ANA).await.unwrap_err();
    assert!(email.message.contains("wallet"), "{}", email.message);
    assert_eq!(computer.get().await, local);
    // The same wallet does, and adds nothing to the log.
    assert_eq!(computer.wallet(&wallet).await.unwrap(), done);
    assert_eq!(computer.log(), log);
}

#[tokio::test]
async fn an_email_account_signs_out_and_in_again_with_no_kit() {
    let computer = Computer::new();
    let account = computer.email(ANA).await.unwrap();
    let log = computer.log();
    assert_eq!(
        computer.sign_out(true).await.unwrap().kind,
        AccountKind::Local
    );
    // Neither another email, new or not, nor a wallet takes the ID over.
    let elsewhere = computer.another();
    let new = computer.email(BEN).await.unwrap_err();
    assert!(new.message.contains("another email"), "{}", new.message);
    elsewhere.email(BEN).await.unwrap();
    let taken = computer.email(BEN).await.unwrap_err();
    assert!(taken.message.contains("another email"), "{}", taken.message);
    let wallet = computer.wallet(&EthKey::from_seed(&[7; 32])).await;
    let wallet = wallet.unwrap_err();
    assert!(wallet.message.contains("your email"), "{}", wallet.message);

    assert_eq!(computer.email(ANA).await.unwrap(), account);
    assert_eq!(computer.log(), log);
}

#[tokio::test]
async fn a_wallet_does_not_take_an_id_the_email_service_may_hold() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    computer.lose.store(true, Ordering::SeqCst);
    let lost = computer.email(ANA).await.unwrap_err();
    assert_eq!(lost.code, ErrorCode::ServiceUnreachable);
    computer.lose.store(false, Ordering::SeqCst);
    let refused = computer.wallet(&wallet).await.unwrap_err();
    assert!(refused.message.contains("email"), "{}", refused.message);
    assert_eq!(computer.email(ANA).await.unwrap().kind, AccountKind::Email);
}

#[tokio::test]
async fn a_page_ends_once_and_only_for_who_waits() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    let code = |ended: Result<Result<SignedIn, WireError>, _>| {
        let ended: Result<_, tokio::task::JoinError> = ended;
        ended.unwrap().unwrap_err().code
    };
    let cancel = |page: &SignInPage| {
        let session = page.session.clone();
        computer
            .wire
            .call(Call::AccountSignInCancel(SignInSession { session }))
    };

    // Turned down on the page; that page answers no other wait.
    let page = computer.page().await;
    let waiting = computer.finish(&page);
    back(&page, &[("error", "access_denied")]).await;
    assert_eq!(code(waiting.await), ErrorCode::SignInDeclined);
    assert_eq!(code(computer.finish(&page).await), ErrorCode::CodeExpired);

    // Cancelled by the window; a page of before cancels nothing.
    let next = computer.page().await;
    let waiting = computer.finish(&next);
    tokio::task::yield_now().await;
    assert!(matches!(cancel(&page).await, Ok(Reply::Done {})));
    assert!(!waiting.is_finished());
    assert_eq!(code(computer.finish(&next).await), ErrorCode::CodeExpired);
    assert!(matches!(cancel(&next).await, Ok(Reply::Done {})));
    assert_eq!(code(waiting.await), ErrorCode::SignInDeclined);

    // Replaced by a new page.
    let first = computer.page().await;
    let waiting = computer.finish(&first);
    tokio::task::yield_now().await;
    let second = computer.page().await;
    assert_eq!(code(waiting.await), ErrorCode::SignInDeclined);

    // The window went away while it waited: the page is of no use then.
    let waiting = computer.finish(&second);
    tokio::task::yield_now().await;
    waiting.abort();
    let _ = waiting.await;
    let mut url = Url::parse(&param(&second, "return")).unwrap();
    url.query_pairs_mut()
        .append_pair("state", &param(&second, "state"))
        .append_pair("code", &signed(&second, &wallet));
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let _ = browser.get(url).send().await;
    assert_eq!(computer.get().await.kind, AccountKind::Local);

    // "Only this device" turned on while the page was open: nothing is
    // linked or kept.
    let log = computer.log();
    let page = computer.page().await;
    computer.network.store(false, Ordering::SeqCst);
    let asked = computer
        .accounts
        .message(&param(&page, "state"), &wallet.address());
    assert!(asked.unwrap_err().contains("Only this device"));
    computer.network.store(true, Ordering::SeqCst);
    let waiting = computer.finish(&page);
    tokio::task::yield_now().await;
    computer.network.store(false, Ordering::SeqCst);
    back(&page, &[("code", &signed(&page, &wallet))]).await;
    assert_eq!(code(waiting.await), ErrorCode::RemoteDisabled);
    computer.network.store(true, Ordering::SeqCst);
    assert_eq!(computer.log(), log);

    // The page is for wallets.
    let method = SignInMethod::Email;
    let email = Call::AccountSignInBegin(SignInBegin { method });
    let refused = computer.wire.call(email).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::BadRequest);
}

#[tokio::test]
async fn a_wallet_owns_its_id_again_after_a_kit_was_restored() {
    let (first, second) = (Computer::new(), Computer::new());
    let wallet = EthKey::from_seed(&[7; 32]);
    let done = first.wallet(&wallet).await.unwrap();
    let kit = first.identity.kit_export(true).unwrap();
    let words = kit.words.to_vec();
    let restored = second.identity.kit_restore(&kit.document, &words, true);
    assert_eq!(restored.unwrap().id, kit.id);
    let entries = second.log().lines().count();
    assert_eq!(second.wallet(&wallet).await.unwrap().wallet, done.wallet);
    assert_eq!(second.log().lines().count(), entries + 1, "bound again");
}
