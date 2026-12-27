// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet account adds an email address (`account.email_add_*`), through
//! the calls the window makes. The sign-in service is the identity
//! library's in-memory stand-in; the wallet's page is answered in its place.

mod computer;

use std::sync::atomic::Ordering;

use broker::Account as _;
use computer::{Computer, ANA, BEN};
use id_eth::EthKey;
use isonomic_proto::account::{ChangeKind, EmailVerify};
use isonomic_proto::{Call, ErrorCode, Reply};

#[tokio::test]
async fn a_wallet_account_adds_an_email_that_then_finds_it() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    let done = computer.wallet(&wallet).await.unwrap();
    let log = computer.log();
    let mut changes = computer.wire.changes().unwrap();

    let Reply::SignInMethods(added) = computer.add_email(ANA).await.unwrap() else {
        panic!("the methods");
    };
    assert_eq!(added.email.as_deref(), Some(ANA));
    assert_eq!(added.wallet.as_ref(), Some(&done.wallet));
    // The service keeps no key: the wallet still lets each computer in.
    assert!(!added.managed);
    assert_eq!(computer.methods().await, added);
    let change = changes.try_recv().unwrap();
    assert_eq!(change.what, ChangeKind::MethodChanged);
    assert_eq!(change.account, done.account);
    // Nothing in the key log changes, and the account is the same.
    assert_eq!(computer.log(), log);
    assert_eq!(computer.get().await, done.account);

    // A second one changes it instead.
    let again = computer.add_email(BEN).await.unwrap_err();
    assert_eq!(again.code, ErrorCode::AccountRefused);

    // A new computer finds the wallet account with the address, and the
    // code alone does not let it in.
    let other = computer.another();
    let found = other.email(ANA).await.unwrap_err();
    assert_eq!(found.code, ErrorCode::AccountRefused);
    assert!(found.message.contains("wallet"), "{}", found.message);
}

#[tokio::test]
async fn only_a_signed_in_wallet_account_adds_an_email() {
    let local = Computer::new();
    let refused = local.add_email_begin(ANA).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);

    let email = Computer::new();
    email.email(ANA).await.unwrap();
    let refused = email.add_email_begin(BEN).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
}

#[tokio::test]
async fn an_address_with_an_account_of_its_own_is_refused_and_spends_the_code() {
    let computer = Computer::new();
    computer.another().email(ANA).await.unwrap();
    computer.wallet(&EthKey::from_seed(&[7; 32])).await.unwrap();

    let challenge = computer.add_email_begin(ANA).await.unwrap();
    let code = computer.code_to(ANA);
    let refused = computer
        .add_email_finish(&challenge, code.clone())
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    let spent = computer
        .add_email_finish(&challenge, code)
        .await
        .unwrap_err();
    assert_eq!(spent.code, ErrorCode::CodeExpired);
    assert_eq!(computer.methods().await.email, None);
}

#[tokio::test]
async fn a_wrong_code_keeps_the_challenge_and_other_calls_cannot_use_it() {
    let computer = Computer::new();
    computer.wallet(&EthKey::from_seed(&[7; 32])).await.unwrap();
    let challenge = computer.add_email_begin(ANA).await.unwrap();
    let right = computer.code_to(ANA);
    let wrong = Computer::wrong(&right);
    let refused = computer
        .add_email_finish(&challenge, wrong)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::CodeWrong);

    // A sign-in's verify does not take the challenge of an add.
    let verify = EmailVerify {
        challenge: challenge.clone(),
        code: right.clone(),
    };
    let other = computer.wire.call(Call::AccountEmailVerify(verify)).await;
    assert_eq!(other.unwrap_err().code, ErrorCode::AccountRefused);

    assert!(computer.add_email_finish(&challenge, right).await.is_ok());
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));
}

#[tokio::test]
async fn a_lost_answer_to_the_add_is_asked_again_with_the_same_code() {
    let computer = Computer::new();
    computer.wallet(&EthKey::from_seed(&[7; 32])).await.unwrap();
    let challenge = computer.add_email_begin(ANA).await.unwrap();
    let code = computer.code_to(ANA);
    computer.lose.store(true, Ordering::SeqCst);
    let lost = computer
        .add_email_finish(&challenge, code.clone())
        .await
        .unwrap_err();
    assert_eq!(lost.code, ErrorCode::ServiceUnreachable);
    assert_eq!(computer.methods().await.email, None);

    computer.lose.store(false, Ordering::SeqCst);
    assert!(computer.add_email_finish(&challenge, code).await.is_ok());
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));
}

#[tokio::test]
async fn signing_out_ends_the_challenge() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    computer.wallet(&wallet).await.unwrap();
    let challenge = computer.add_email_begin(ANA).await.unwrap();
    let code = computer.code_to(ANA);
    computer.sign_out(true).await.unwrap();
    computer.wallet(&wallet).await.unwrap();
    let ended = computer
        .add_email_finish(&challenge, code)
        .await
        .unwrap_err();
    assert_eq!(ended.code, ErrorCode::CodeExpired);
}

#[tokio::test]
async fn the_address_stays_through_a_sign_out_and_a_sign_in_again() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    computer.wallet(&wallet).await.unwrap();
    computer.add_email(ANA).await.unwrap();
    computer.sign_out(true).await.unwrap();
    assert_eq!(computer.methods().await.email, None);
    computer.wallet(&wallet).await.unwrap();
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));
    let again = computer.add_email_begin(BEN).await.unwrap_err();
    assert_eq!(again.code, ErrorCode::AccountRefused);
}
