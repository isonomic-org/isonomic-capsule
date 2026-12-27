// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet account changes or removes its email (`account.email_change_*`,
//! `account.email_remove`), through the calls the window makes. The
//! sign-in service is the identity library's in-memory stand-in; the
//! wallet's page is answered in its place.

mod computer;

use std::sync::atomic::Ordering;

use broker::Account as _;
use computer::{Computer, ANA, BEN};
use id_eth::EthKey;
use isonomic_proto::account::{
    AccountKind, ChangeKind, EmailBegin, EmailChangeFinish, EmailOutcome, EmailRemove, OneTimeCode,
    SignInMethods, WalletCreate,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};

const CAL: &str = "cal@home.test";

fn wallet() -> EthKey {
    EthKey::from_seed(&[7; 32])
}

/// A wallet account, signed in here, that added `ANA`.
async fn with_ana() -> Computer {
    let computer = Computer::new();
    computer.wallet(&wallet()).await.unwrap();
    computer.add_email(ANA).await.unwrap();
    computer
}

/// Ask to change the account's email to `email`; gives the challenge.
async fn begin(computer: &Computer, email: &str) -> Result<String, WireError> {
    computer.login.lock().unwrap().advance(31);
    let begin = EmailBegin {
        email: email.into(),
    };
    match computer
        .wire
        .call(Call::AccountEmailChangeBegin(begin))
        .await?
    {
        Reply::Challenge(sent) => {
            assert_eq!(sent.email.as_deref(), Some(email));
            Ok(sent.challenge)
        }
        other => panic!("{other:?}"),
    }
}

async fn finish(
    computer: &Computer,
    challenge: &str,
    code: OneTimeCode,
    old_code: OneTimeCode,
) -> Result<SignInMethods, WireError> {
    let finish = EmailChangeFinish {
        challenge: challenge.into(),
        code,
        old_code,
    };
    match computer
        .wire
        .call(Call::AccountEmailChangeFinish(finish))
        .await?
    {
        Reply::SignInMethods(methods) => Ok(methods),
        other => panic!("{other:?}"),
    }
}

async fn remove(computer: &Computer) -> Result<SignInMethods, WireError> {
    match computer
        .wire
        .call(Call::AccountEmailRemove(EmailRemove {}))
        .await?
    {
        Reply::SignInMethods(methods) => Ok(methods),
        other => panic!("{other:?}"),
    }
}

/// Whether a code to `email` finds an account, asked from a new computer.
async fn finds(computer: &Computer, email: &str) -> Result<EmailOutcome, WireError> {
    let (_, outcome) = computer.another().verified(email).await?;
    Ok(outcome)
}

#[tokio::test]
async fn a_wallet_account_changes_its_email_with_a_code_to_each_address() {
    let computer = with_ana().await;
    let (log, account) = (computer.log(), computer.get().await);
    let mut changes = computer.wire.changes().unwrap();

    let challenge = begin(&computer, BEN).await.unwrap();
    let (new, old) = (computer.code_to(BEN), computer.code_to(ANA));
    let changed = finish(&computer, &challenge, new, old).await.unwrap();
    assert_eq!(changed.email.as_deref(), Some(BEN));
    assert!(changed.wallet.is_some() && !changed.managed);
    assert_eq!(computer.methods().await, changed);
    let told = changes.try_recv().unwrap();
    assert_eq!(
        (told.what, told.account),
        (ChangeKind::MethodChanged, account)
    );
    assert_eq!(computer.log(), log);

    // The new address finds the wallet account, and the old one nothing.
    let found = finds(&computer, BEN).await.unwrap_err();
    assert!(found.message.contains("wallet"), "{}", found.message);
    assert_eq!(finds(&computer, ANA).await.unwrap(), EmailOutcome::New);
    // The change is spent.
    let (new, old) = (computer.code_to(BEN), computer.code_to(ANA));
    let spent = finish(&computer, &challenge, new, old).await.unwrap_err();
    assert_eq!(spent.code, ErrorCode::CodeExpired);
}

#[tokio::test]
async fn wrong_codes_keep_the_change_and_say_which_address() {
    let computer = with_ana().await;
    let challenge = begin(&computer, BEN).await.unwrap();
    let (new, old) = (computer.code_to(BEN), computer.code_to(ANA));

    let refused = finish(&computer, &challenge, new.clone(), Computer::wrong(&old))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::CodeWrong);
    assert!(
        refused.message.contains("current email"),
        "{}",
        refused.message
    );
    let refused = finish(&computer, &challenge, Computer::wrong(&new), old.clone())
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::CodeWrong);
    assert!(!refused.message.contains("current"), "{}", refused.message);
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));

    // Another call's challenge is not this one's.
    let other = finish(&computer, "ab", new.clone(), old.clone()).await;
    assert_eq!(other.unwrap_err().code, ErrorCode::CodeExpired);
    let changed = finish(&computer, &challenge, new, old).await.unwrap();
    assert_eq!(changed.email.as_deref(), Some(BEN));
}

#[tokio::test]
async fn each_code_counts_only_for_its_own_address() {
    let computer = with_ana().await;
    let challenge = begin(&computer, BEN).await.unwrap();
    let (new, old) = (computer.code_to(BEN), computer.code_to(ANA));
    assert_ne!(new.reveal(), old.reveal());

    // The codes swapped: the current address's is checked first.
    let swapped = finish(&computer, &challenge, old.clone(), new.clone())
        .await
        .unwrap_err();
    assert_eq!(swapped.code, ErrorCode::CodeWrong);
    assert!(
        swapped.message.contains("current email"),
        "{}",
        swapped.message
    );
    // The new address's code alone, twice, changes nothing.
    for _ in 0..2 {
        let alone = finish(&computer, &challenge, new.clone(), Computer::wrong(&old))
            .await
            .unwrap_err();
        assert_eq!(alone.code, ErrorCode::CodeWrong);
    }
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));
    assert!(found_by(&computer, ANA).await);
    assert_eq!(finds(&computer, BEN).await.unwrap(), EmailOutcome::New);
}

#[tokio::test]
async fn a_lost_answer_to_the_change_is_asked_again_with_the_same_codes() {
    let computer = with_ana().await;
    let challenge = begin(&computer, BEN).await.unwrap();
    let (new, old) = (computer.code_to(BEN), computer.code_to(ANA));
    computer.lose.store(true, Ordering::SeqCst);
    let lost = finish(&computer, &challenge, new.clone(), old.clone())
        .await
        .unwrap_err();
    assert_eq!(lost.code, ErrorCode::ServiceUnreachable);
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));

    computer.lose.store(false, Ordering::SeqCst);
    let changed = finish(&computer, &challenge, new, old).await.unwrap();
    assert_eq!(changed.email.as_deref(), Some(BEN));
    assert!(found_by(&computer, BEN).await);
    assert_eq!(finds(&computer, ANA).await.unwrap(), EmailOutcome::New);
}

#[tokio::test]
async fn a_change_is_refused_to_its_own_address_or_one_with_an_account() {
    let computer = with_ana().await;
    let same = begin(&computer, ANA).await.unwrap_err();
    assert_eq!(same.code, ErrorCode::AccountRefused);

    computer.another().email(CAL).await.unwrap();
    let challenge = begin(&computer, CAL).await.unwrap();
    let (new, old) = (computer.code_to(CAL), computer.code_to(ANA));
    let taken = finish(&computer, &challenge, new.clone(), old.clone())
        .await
        .unwrap_err();
    assert_eq!(taken.code, ErrorCode::AccountRefused);
    let spent = finish(&computer, &challenge, new, old).await.unwrap_err();
    assert_eq!(spent.code, ErrorCode::CodeExpired);
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));
}

#[tokio::test]
async fn a_wallet_account_removes_its_email_and_keeps_its_wallet() {
    let computer = with_ana().await;
    let mut changes = computer.wire.changes().unwrap();
    // A change under way ends with the removal.
    let challenge = begin(&computer, BEN).await.unwrap();
    let (new, old) = (computer.code_to(BEN), computer.code_to(ANA));

    let removed = remove(&computer).await.unwrap();
    assert_eq!(removed.email, None);
    assert!(removed.wallet.is_some());
    assert_eq!(computer.methods().await, removed);
    assert_eq!(changes.try_recv().unwrap().what, ChangeKind::MethodChanged);
    assert_eq!(finds(&computer, ANA).await.unwrap(), EmailOutcome::New);
    // The change under way can't go on.
    let ended = finish(&computer, &challenge, new, old).await.unwrap_err();
    assert_eq!(ended.code, ErrorCode::AccountRefused);

    // Nothing is left to remove or change; one can be added again.
    assert_eq!(
        remove(&computer).await.unwrap_err().code,
        ErrorCode::AccountRefused
    );
    let none = begin(&computer, BEN).await.unwrap_err();
    assert_eq!(none.code, ErrorCode::AccountRefused);
    computer.add_email(BEN).await.unwrap();
    assert_eq!(computer.methods().await.email.as_deref(), Some(BEN));
}

#[tokio::test]
async fn an_email_that_is_the_only_way_in_is_not_removed() {
    let computer = Computer::new();
    computer.email(ANA).await.unwrap();
    let refused = remove(&computer).await.unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (
            ErrorCode::AccountRefused,
            "The email is this account's only way to sign in. Link a wallet first."
        )
    );
    // The sign-in service can't change an email account's address yet.
    let change = begin(&computer, BEN).await.unwrap_err();
    assert_eq!(change.code, ErrorCode::UnknownMethod);
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));
}

#[tokio::test]
async fn the_built_in_wallet_and_a_local_computer_have_no_email_to_change() {
    let local = Computer::new();
    for refused in [
        begin(&local, ANA).await.unwrap_err(),
        remove(&local).await.unwrap_err(),
    ] {
        assert_eq!(refused.code, ErrorCode::AccountRefused);
    }

    // The built-in wallet made with the kit alone has no email.
    let kit = Computer::new();
    kit.kit_saved();
    let create = WalletCreate {
        email_challenge: None,
        kit_confirmed: true,
    };
    kit.wire
        .call(Call::AccountWalletCreate(create))
        .await
        .unwrap();
    assert_eq!(kit.get().await.kind, AccountKind::IsonomicWallet);
    for refused in [
        begin(&kit, ANA).await.unwrap_err(),
        remove(&kit).await.unwrap_err(),
    ] {
        assert_eq!(refused.code, ErrorCode::AccountRefused);
    }

    // The one made with an email is kept by the service with it: the
    // email is its only way to sign in.
    let mailed = Computer::new();
    let (challenge, _) = mailed.verified(ANA).await.unwrap();
    let create = WalletCreate {
        email_challenge: Some(challenge),
        kit_confirmed: false,
    };
    mailed
        .wire
        .call(Call::AccountWalletCreate(create))
        .await
        .unwrap();
    assert_eq!(mailed.get().await.kind, AccountKind::IsonomicWallet);
    let refused = remove(&mailed).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    assert!(refused.message.contains("only way"), "{}", refused.message);
    let change = begin(&mailed, BEN).await.unwrap_err();
    assert_eq!(change.code, ErrorCode::UnknownMethod);
}

#[tokio::test]
async fn only_this_device_refuses_each_call_and_changes_nothing() {
    let computer = with_ana().await;
    let challenge = begin(&computer, BEN).await.unwrap();
    let (new, old) = (computer.code_to(BEN), computer.code_to(ANA));
    computer.network.store(false, Ordering::SeqCst);
    let off = [
        begin(&computer, CAL).await.unwrap_err(),
        finish(&computer, &challenge, new.clone(), old.clone())
            .await
            .unwrap_err(),
        remove(&computer).await.unwrap_err(),
    ];
    for refused in off {
        assert_eq!(refused.code, ErrorCode::RemoteDisabled);
    }
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));
    computer.network.store(true, Ordering::SeqCst);
    let changed = finish(&computer, &challenge, new, old).await.unwrap();
    assert_eq!(changed.email.as_deref(), Some(BEN));
}

#[tokio::test]
async fn an_unreachable_service_changes_nothing_and_the_change_can_go_on() {
    let computer = with_ana().await;
    computer.away.store(true, Ordering::SeqCst);
    let away = begin(&computer, BEN).await.unwrap_err();
    assert_eq!(away.code, ErrorCode::ServiceUnreachable);
    let away = remove(&computer).await.unwrap_err();
    assert_eq!(away.code, ErrorCode::ServiceUnreachable);
    assert_eq!(computer.methods().await.email.as_deref(), Some(ANA));

    computer.away.store(false, Ordering::SeqCst);
    let challenge = begin(&computer, BEN).await.unwrap();
    let (new, old) = (computer.code_to(BEN), computer.code_to(ANA));
    computer.away.store(true, Ordering::SeqCst);
    let away = finish(&computer, &challenge, new.clone(), old.clone())
        .await
        .unwrap_err();
    assert_eq!(away.code, ErrorCode::ServiceUnreachable);
    computer.away.store(false, Ordering::SeqCst);
    let changed = finish(&computer, &challenge, new, old).await.unwrap();
    assert_eq!(changed.email.as_deref(), Some(BEN));
    let removed = remove(&computer).await.unwrap();
    assert_eq!(removed.email, None);
}

#[tokio::test]
async fn an_address_changed_on_another_computer_is_neither_changed_nor_removed_here() {
    let first = with_ana().await;
    let second = first.another();
    second.wallet(&wallet()).await.unwrap();
    // The second computer doesn't know the address the first added, and
    // its add changes it at the service.
    assert_eq!(second.methods().await.email, None);
    second.add_email(BEN).await.unwrap();

    // The first computer's key log is older than the one the service
    // holds now: it signs in again first.
    let behind = remove(&first).await.unwrap_err();
    assert_eq!(behind.code, ErrorCode::AccountRefused);
    assert!(
        behind.message.contains("Sign in again"),
        "{}",
        behind.message
    );
    let challenge = begin(&first, CAL).await.unwrap();
    let (new, old) = (first.code_to(CAL), first.code_to(ANA));
    let refused = finish(&first, &challenge, new, old).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    assert!(
        refused.message.contains("another computer"),
        "{}",
        refused.message
    );
    assert_eq!(finds(&first, CAL).await.unwrap(), EmailOutcome::New);
    // The address it had is forgotten, as no longer the account's.
    assert_eq!(first.methods().await.email, None);
    assert!(found_by(&first, BEN).await);
}

#[tokio::test]
async fn an_address_removed_after_another_computer_changed_it_is_forgotten_here() {
    let first = with_ana().await;
    let second = first.another();
    second.wallet(&wallet()).await.unwrap();
    second.add_email(BEN).await.unwrap();
    first.sign_out(true).await.unwrap();
    first.wallet(&wallet()).await.unwrap();
    assert_eq!(first.methods().await.email.as_deref(), Some(ANA));

    let refused = remove(&first).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    assert!(
        refused.message.contains("another computer"),
        "{}",
        refused.message
    );
    assert_eq!(first.methods().await.email, None);
    assert!(found_by(&first, BEN).await);
}

/// Whether a code to `email` finds a wallet account.
async fn found_by(computer: &Computer, email: &str) -> bool {
    let found = finds(computer, email).await;
    found.is_err_and(|e| e.message.contains("wallet"))
}
