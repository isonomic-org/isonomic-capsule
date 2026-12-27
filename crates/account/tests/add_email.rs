// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet account adds an email address (`account.email_add_*`), through
//! the calls the window makes. The sign-in service is the identity
//! library's in-memory stand-in; the wallet's page is answered in its place.

mod computer;

use broker::Account as _;
use computer::{Computer, ANA, BEN};
use iam_account::Email;
use id_eth::EthKey;
use isonomic_proto::account::{ChangeKind, EmailBegin, EmailVerify, GetMethods, OneTimeCode};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};

/// Ask for a code to `email`; gives the challenge.
async fn begin(computer: &Computer, email: &str) -> Result<String, WireError> {
    computer.login.lock().unwrap().advance(31);
    let begin = EmailBegin {
        email: email.into(),
    };
    match computer
        .wire
        .call(Call::AccountEmailAddBegin(begin))
        .await?
    {
        Reply::Challenge(sent) => Ok(sent.challenge),
        other => panic!("{other:?}"),
    }
}

fn code_to(computer: &Computer, email: &str) -> OneTimeCode {
    let login = computer.login.lock().unwrap();
    let code = login.last_code(&Email::parse(email).unwrap()).unwrap();
    OneTimeCode::new(code.digits())
}

async fn finish(
    computer: &Computer,
    challenge: &str,
    code: OneTimeCode,
) -> Result<Reply, WireError> {
    let add = EmailVerify {
        challenge: challenge.into(),
        code,
    };
    computer.wire.call(Call::AccountEmailAddFinish(add)).await
}

async fn add(computer: &Computer, email: &str) -> Result<Reply, WireError> {
    let challenge = begin(computer, email).await?;
    finish(computer, &challenge, code_to(computer, email)).await
}

async fn methods(computer: &Computer) -> isonomic_proto::account::SignInMethods {
    match computer
        .wire
        .call(Call::AccountMethods(GetMethods {}))
        .await
    {
        Ok(Reply::SignInMethods(methods)) => methods,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_wallet_account_adds_an_email_that_then_finds_it() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    let done = computer.wallet(&wallet).await.unwrap();
    let log = computer.log();
    let mut changes = computer.wire.changes().unwrap();

    let Reply::SignInMethods(added) = add(&computer, ANA).await.unwrap() else {
        panic!("the methods");
    };
    assert_eq!(added.email.as_deref(), Some(ANA));
    assert_eq!(added.wallet.as_ref(), Some(&done.wallet));
    // The service keeps no key: the wallet still lets each computer in.
    assert!(!added.managed);
    assert_eq!(methods(&computer).await, added);
    let change = changes.try_recv().unwrap();
    assert_eq!(change.what, ChangeKind::MethodChanged);
    assert_eq!(change.account, done.account);
    // Nothing in the key log changes, and the account is the same.
    assert_eq!(computer.log(), log);
    assert_eq!(computer.get().await, done.account);

    // A second one changes it instead.
    let again = add(&computer, BEN).await.unwrap_err();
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
    let refused = begin(&local, ANA).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);

    let email = Computer::new();
    email.email(ANA).await.unwrap();
    let refused = begin(&email, BEN).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
}

#[tokio::test]
async fn an_address_with_an_account_of_its_own_is_refused_and_spends_the_code() {
    let computer = Computer::new();
    computer.another().email(ANA).await.unwrap();
    computer.wallet(&EthKey::from_seed(&[7; 32])).await.unwrap();

    let challenge = begin(&computer, ANA).await.unwrap();
    let code = code_to(&computer, ANA);
    let refused = finish(&computer, &challenge, code.clone())
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    let spent = finish(&computer, &challenge, code).await.unwrap_err();
    assert_eq!(spent.code, ErrorCode::CodeExpired);
    assert_eq!(methods(&computer).await.email, None);
}

#[tokio::test]
async fn a_wrong_code_keeps_the_challenge_and_other_calls_cannot_use_it() {
    let computer = Computer::new();
    computer.wallet(&EthKey::from_seed(&[7; 32])).await.unwrap();
    let challenge = begin(&computer, ANA).await.unwrap();
    let right = code_to(&computer, ANA);
    let wrong = OneTimeCode::new(if right.reveal() == "000000" {
        "111111"
    } else {
        "000000"
    });
    let refused = finish(&computer, &challenge, wrong).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::CodeWrong);

    // A sign-in's verify does not take the challenge of an add.
    let verify = EmailVerify {
        challenge: challenge.clone(),
        code: right.clone(),
    };
    let other = computer.wire.call(Call::AccountEmailVerify(verify)).await;
    assert_eq!(other.unwrap_err().code, ErrorCode::AccountRefused);

    assert!(finish(&computer, &challenge, right).await.is_ok());
    assert_eq!(methods(&computer).await.email.as_deref(), Some(ANA));
}

#[tokio::test]
async fn signing_out_ends_the_challenge() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    computer.wallet(&wallet).await.unwrap();
    let challenge = begin(&computer, ANA).await.unwrap();
    let code = code_to(&computer, ANA);
    computer.sign_out(true).await.unwrap();
    computer.wallet(&wallet).await.unwrap();
    let ended = finish(&computer, &challenge, code).await.unwrap_err();
    assert_eq!(ended.code, ErrorCode::CodeExpired);
}

#[tokio::test]
async fn the_address_stays_through_a_sign_out_and_a_sign_in_again() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    computer.wallet(&wallet).await.unwrap();
    add(&computer, ANA).await.unwrap();
    computer.sign_out(true).await.unwrap();
    assert_eq!(methods(&computer).await.email, None);
    computer.wallet(&wallet).await.unwrap();
    assert_eq!(methods(&computer).await.email.as_deref(), Some(ANA));
    let again = begin(&computer, BEN).await.unwrap_err();
    assert_eq!(again.code, ErrorCode::AccountRefused);
}
