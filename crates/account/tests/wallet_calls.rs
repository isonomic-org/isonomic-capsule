// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a wallet inside the window, through the engine's
//! account calls: `account.wallet_create` for the built-in wallet, and
//! `account.wallet_pair_*` for a phone wallet, through the stand-in relay
//! and phone on 127.0.0.1. The sign-in service is the tests' in memory.

mod computer;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use account::phone::LINK_NOT_YET;
use broker::Account as _;
use computer::phone::{phone, setup, signs, Rig, Timer, PROJECT};
use computer::{hex, Computer, ANA, NOW};
use id_eth::EthKey;
use isonomic_proto::account::{
    Account, AccountKind, Anchor, ChangeKind, EmailBegin, EmailFinish, GetAccount, GetMethods,
    PairingBegin, PairingPurpose, PairingSession, PairingState, PairingStatus, PairingStep,
    SignInMethods, SignOut, WalletCreate, WalletPairing,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use walletconnect::stand_in::Reply as Answer;

fn create(email_challenge: Option<String>, kit_confirmed: bool) -> Call {
    Call::AccountWalletCreate(WalletCreate {
        email_challenge,
        kit_confirmed,
    })
}

async fn account(wire: &impl broker::Account, call: Call) -> Result<Account, WireError> {
    match wire.call(call).await? {
        Reply::Account(account) => Ok(account),
        other => panic!("{other:?}"),
    }
}

fn code(answered: Result<impl std::fmt::Debug, WireError>) -> (ErrorCode, String) {
    let e = answered.expect_err("refused");
    (e.code, e.message)
}

async fn methods(wire: &impl broker::Account) -> SignInMethods {
    match wire.call(Call::AccountMethods(GetMethods {})).await {
        Ok(Reply::SignInMethods(methods)) => methods,
        other => panic!("{other:?}"),
    }
}

/// The person confirmed saving the recovery kit.
fn kit_saved(computer: &Computer) {
    computer.identity.person_id().unwrap();
    computer.identity.kit_export(true).unwrap();
    computer.identity.kit_saved().unwrap();
}

#[tokio::test]
async fn the_built_in_wallet_with_the_kit_is_this_ids_and_works_offline() {
    let computer = Computer::new();
    let (wire, mut changes) = (&*computer.wire, computer.wire.changes().unwrap());
    let neither = code(wire.call(create(None, false)).await);
    assert_eq!(neither.0, ErrorCode::BadRequest);
    let early = code(wire.call(create(None, true)).await);
    let first = "Save your recovery kit first, then confirm it.";
    assert_eq!(early, (ErrorCode::AccountRefused, first.into()));

    kit_saved(&computer);
    computer.network.store(false, Ordering::SeqCst);
    let made = account(wire, create(None, true)).await.unwrap();
    let id = computer.identity.person_id().unwrap();
    assert_eq!(
        (&made.address, made.kind, made.deployed, made.anchor),
        (&id, AccountKind::IsonomicWallet, false, Anchor::Paused)
    );
    let told = changes.try_recv().unwrap();
    assert_eq!(
        (told.what, told.account),
        (ChangeKind::SignedIn, made.clone())
    );
    computer.network.store(true, Ordering::SeqCst);
    let read = computer.get().await;
    assert_eq!(
        (read.kind, read.anchor),
        (AccountKind::IsonomicWallet, Anchor::NotAnchored)
    );
    let ways = methods(wire).await;
    assert_eq!((ways.email, ways.wallet, ways.managed), (None, None, false));

    // Signed in: no second one; and a restart reads the kind back.
    let again = code(wire.call(create(None, true)).await);
    assert_eq!(again.0, ErrorCode::AccountRefused);
    let restarted = computer.again(false);
    let read = account(&restarted, Call::AccountGet(GetAccount {})).await;
    assert_eq!(read.unwrap().kind, AccountKind::IsonomicWallet);

    // Not an email account: nothing to read joins from, no email added.
    assert_eq!(wire.catch_up().await, 0);
    let email = ANA.to_string();
    let add = code(
        wire.call(Call::AccountEmailAddBegin(EmailBegin { email }))
            .await,
    );
    assert_eq!(add.0, ErrorCode::AccountRefused);
    assert!(add.1.contains("built-in wallet"), "{}", add.1);
    // An engine with no sign-in service or page still signs out of it.
    let out = Call::AccountSignOut(SignOut { keep_data: true });
    let out = account(&restarted, out).await.unwrap();
    assert_eq!((out.kind, out.address), (AccountKind::Local, id));
}

#[tokio::test]
async fn the_built_in_wallet_with_an_email_is_kept_by_the_service() {
    let computer = Computer::new();
    let wire = &*computer.wire;
    let (challenge, _) = computer.verified(ANA).await.unwrap();
    computer.network.store(false, Ordering::SeqCst);
    let off = code(wire.call(create(Some(challenge.clone()), false)).await);
    assert_eq!(off.0, ErrorCode::RemoteDisabled);
    computer.network.store(true, Ordering::SeqCst);

    let made = account(wire, create(Some(challenge), false)).await.unwrap();
    assert_eq!(made.kind, AccountKind::IsonomicWallet);
    assert_eq!(made.address, computer.identity.person_id().unwrap());
    let ways = methods(wire).await;
    assert_eq!((ways.email.as_deref(), ways.managed), (Some(ANA), true));
    let read = account(&computer.again(true), Call::AccountGet(GetAccount {})).await;
    assert_eq!(read.unwrap().kind, AccountKind::IsonomicWallet);

    // A second computer: the address has an account, so it is not new.
    let other = computer.another();
    let (challenge, _) = other.verified(ANA).await.unwrap();
    let taken = code(
        other
            .wire
            .call(create(Some(challenge.clone()), false))
            .await,
    );
    assert_eq!(taken.0, ErrorCode::BadRequest);
    // It joins by the email, and the first computer reads that from the
    // service, as for an email account.
    let mut changes = computer.wire.changes().unwrap();
    let join = Call::AccountEmailJoin(EmailFinish { challenge });
    assert_eq!(
        account(&*other.wire, join).await.unwrap().address,
        made.address
    );
    assert_eq!(computer.wire.catch_up().await, 1);
    assert_eq!(changes.try_recv().unwrap().what, ChangeKind::DeviceJoined);
    // With no sign-in service an email can't be the way back.
    let alone = computer.another();
    let none = alone.again(false);
    let unreachable = code(none.call(create(Some("ab".repeat(16)), false)).await);
    assert_eq!(unreachable.0, ErrorCode::ServiceUnreachable);
}

async fn begin(computer: &Computer, purpose: PairingPurpose) -> Result<WalletPairing, WireError> {
    let call = Call::AccountWalletPairBegin(PairingBegin { purpose });
    match computer.wire.call(call).await? {
        Reply::WalletPairing(pairing) => Ok(pairing),
        other => panic!("{other:?}"),
    }
}

fn status_call(session: &str, after: Option<u32>) -> Call {
    let session = session.to_string();
    Call::AccountWalletPairStatus(PairingStatus { session, after })
}

async fn status(wire: &Arc<account::Wire>, session: &str, after: Option<u32>) -> PairingStep {
    match wire.call(status_call(session, after)).await {
        Ok(Reply::PairingStep(step)) => step,
        other => panic!("{other:?}"),
    }
}

fn cancel_call(session: &str) -> Call {
    let session = session.to_string();
    Call::AccountWalletPairCancel(PairingSession { session })
}

#[tokio::test]
async fn a_phone_wallet_signs_up_step_by_step() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let mut changes = computer.wire.changes().unwrap();
    let key = EthKey::from_seed(&[7; 32]);
    let pairing = begin(&computer, PairingPurpose::SignUp).await.unwrap();
    assert_eq!(
        (pairing.expires_at, pairing.computer_name.as_str()),
        (NOW as u64 + 300, "Ana's Mac")
    );
    let wire = &computer.wire;
    let first = status(wire, &pairing.session, None).await;
    assert_eq!((first.step, &first.state), (1, &PairingState::Waiting));

    // A status waits for the scan; one whose call is dropped ends nothing.
    let dropped = tokio::spawn({
        let (wire, session) = (Arc::clone(wire), pairing.session.clone());
        async move { status(&wire, &session, Some(1)).await }
    });
    tokio::task::yield_now().await;
    dropped.abort();
    let scanned =
        phone(&key, signs([7; 32])).scan(&rig.relay.url, PROJECT, &pairing.uri, NOW as u64);
    let wallet = hex(&key.address());
    let connected = status(wire, &pairing.session, Some(1)).await;
    assert_eq!(connected.step, 2);
    assert_eq!(
        connected.state,
        PairingState::Connected {
            wallet: wallet.clone(),
            wallet_name: "Test Wallet".into()
        }
    );
    let signing = status(wire, &pairing.session, Some(2)).await;
    assert_eq!((signing.step, signing.state), (3, PairingState::Signing));
    let done = status(wire, &pairing.session, Some(3)).await;
    let PairingState::Done {
        account,
        wallet: by,
    } = &done.state
    else {
        panic!("{done:?}");
    };
    assert_eq!(done.step, 4);
    assert_eq!(
        (account.kind, &account.address, by),
        (AccountKind::Wallet, &wallet, &wallet)
    );
    assert!(scanned.await.unwrap().unwrap().deleted);
    let told = changes.try_recv().unwrap();
    assert_eq!(
        (told.what, told.account.kind),
        (ChangeKind::SignedIn, AccountKind::Wallet)
    );

    // Ended: past its last step the end again, before it the step after.
    assert_eq!(status(wire, &pairing.session, Some(9)).await, done);
    assert_eq!(status(wire, &pairing.session, None).await, done);
    assert_eq!(status(wire, &pairing.session, Some(0)).await, first);
    // Signed in: a sign-up or a join is refused at once.
    for purpose in [PairingPurpose::SignUp, PairingPurpose::Join] {
        let refused = code(begin(&computer, purpose).await);
        assert_eq!(refused.0, ErrorCode::AccountRefused);
    }
}

#[tokio::test]
async fn a_cancel_declines_a_waiting_status_and_is_done_for_any_session() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let pairing = begin(&computer, PairingPurpose::SignUp).await.unwrap();
    let waiting = tokio::spawn({
        let (wire, session) = (Arc::clone(&computer.wire), pairing.session.clone());
        async move { status(&wire, &session, Some(1)).await }
    });
    tokio::task::yield_now().await;
    computer.network.store(false, Ordering::SeqCst);
    for session in [pairing.session.as_str(), pairing.session.as_str(), "none"] {
        let done = computer.wire.call(cancel_call(session)).await;
        assert_eq!(done, Ok(Reply::Done {}), "offline, ended or unknown");
    }
    let declined = waiting.await.unwrap();
    assert_eq!((declined.step, declined.state), (2, PairingState::Declined));
    computer.network.store(true, Ordering::SeqCst);
    let unknown = code(computer.wire.call(status_call("none", None)).await);
    assert_eq!(unknown.0, ErrorCode::CodeExpired);
    for empty in [status_call("", None), cancel_call("")] {
        assert_eq!(
            code(computer.wire.call(empty).await).0,
            ErrorCode::BadRequest
        );
    }
    let newer = code(begin(&computer, PairingPurpose::Unrecognized).await);
    assert_eq!(newer.0, ErrorCode::BadRequest);
    assert_eq!(computer.accounts.account().unwrap(), None);
}

#[tokio::test]
async fn begin_follows_the_purposes_rules_the_network_and_the_set_up() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    // No project ID: the relay can't be asked.
    let timer = Timer::new();
    let unset = setup(&rig.relay.url, None, &timer);
    computer.accounts.serve_phone(unset);
    let unset = code(begin(&computer, PairingPurpose::SignUp).await);
    assert_eq!(unset.0, ErrorCode::ServiceUnreachable);

    let computer = Computer::new();
    rig.serve(&computer);
    let link = code(begin(&computer, PairingPurpose::Link).await);
    assert_eq!(
        link,
        (
            ErrorCode::AccountRefused,
            "This computer is not signed in.".into()
        )
    );
    computer.network.store(false, Ordering::SeqCst);
    let off = code(begin(&computer, PairingPurpose::Join).await);
    assert_eq!(off.0, ErrorCode::RemoteDisabled);
    let off = code(computer.wire.call(status_call("none", None)).await);
    assert_eq!(off.0, ErrorCode::RemoteDisabled);
    computer.network.store(true, Ordering::SeqCst);

    // Signed in, a link ends refused before anything reaches the relay.
    computer.email(ANA).await.unwrap();
    let pairing = begin(&computer, PairingPurpose::Link).await.unwrap();
    let refused = status(&computer.wire, &pairing.session, Some(1)).await;
    let why = LINK_NOT_YET.to_string();
    assert_eq!(
        (refused.step, refused.state),
        (2, PairingState::Refused { why })
    );
    assert_eq!(rig.relay.connections(), (0, 0));
}

#[tokio::test]
async fn a_phone_wallet_that_refuses_ends_declined_on_the_wire() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let key = EthKey::from_seed(&[7; 32]);
    let pairing = begin(&computer, PairingPurpose::SignUp).await.unwrap();
    let scanned =
        phone(&key, Answer::Refuse).scan(&rig.relay.url, PROJECT, &pairing.uri, NOW as u64);
    let end = status(&computer.wire, &pairing.session, Some(3)).await;
    assert_eq!((end.step, end.state), (4, PairingState::Declined));
    scanned.await.unwrap().unwrap();
}
