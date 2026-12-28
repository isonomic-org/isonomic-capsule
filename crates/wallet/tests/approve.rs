// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `wallet.approve`: the checks before the person is asked, the touch,
//! sending only what was confirmed, and a request held while approved.

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use isonomic_proto::wallet::{OperationState, Read, WalletChangeKind};
use isonomic_proto::{Call, ErrorCode, Reply};
use support::*;
use wallet::{NoPresence, Presence, PresenceError, StandInPresence};

/// The request `asked` still waits on the sheet.
async fn still_waits(served: &Served, asked: &str) {
    let Ok(Reply::WalletPending(sheet)) = served.call(None, Call::WalletPending(Read {})).await
    else {
        panic!("no sheet");
    };
    assert!(sheet.requests.iter().any(|r| r.id == asked), "{sheet:?}");
}

#[tokio::test]
async fn the_touch_then_the_confirmed_calls_are_sent_and_the_asker_hears_it() {
    let presence = yes();
    let served = served(Some(built_in()), presence.clone());
    let asked = served.ask(Some(APP), send("10000000000000000")).await;
    let mut changes = served.changes();

    let result = served.call(Some(APP), Call::WalletResult(id(&asked)));
    let approve = served.call(None, Call::WalletApprove(id(&asked)));
    let (result, approved) = tokio::join!(result, approve);
    let Ok(Reply::WalletSent(sent)) = approved else {
        panic!("{approved:?}");
    };
    assert_eq!(sent.operation, "0xop1");
    assert!(matches!(result, Ok(Reply::WalletSent(ref heard)) if *heard == sent));
    assert_eq!(presence.asked(), ["send 0.01 ETH to 0x0000…11ce"]);
    let sent_calls = served.sender.sent.lock().unwrap().clone();
    assert_eq!(sent_calls, [send("10000000000000000").calls]);

    let ended = changes.recv().await.unwrap();
    assert_eq!(ended.what, WalletChangeKind::RequestEnded);
    assert_eq!(ended.operation.as_deref(), Some("0xop1"));
    let Ok(Reply::WalletActivity(activity)) =
        served.call(None, Call::WalletActivity(Read {})).await
    else {
        panic!("no activity");
    };
    let [operation] = activity.operations.as_slice() else {
        panic!("{activity:?}");
    };
    assert_eq!(operation.state, OperationState::Sent);
    assert_eq!(operation.at, NOW as u64);
    assert_eq!(operation.summary, "Send 0.01 ETH to 0x0000…11ce");
    let again = served.call(None, Call::WalletApprove(id(&asked))).await;
    assert_eq!(code(again), ErrorCode::AccountRefused);
}

#[tokio::test]
async fn only_the_built_in_wallet_signs_here() {
    let served = served(Some(phone()), yes());
    let asked = served.ask(None, send("1")).await;
    let approve = served.call(None, Call::WalletApprove(id(&asked))).await;
    assert_eq!(code(approve), ErrorCode::AccountRefused);
    still_waits(&served, &asked).await;
}

#[tokio::test]
async fn nobody_is_asked_while_nothing_could_be_sent() {
    let presence = yes();
    let served = served(Some(built_in()), presence.clone());
    let asked = served.ask(None, send("1")).await;

    served.online.store(false, Ordering::SeqCst);
    let approve = served.call(None, Call::WalletApprove(id(&asked))).await;
    assert_eq!(code(approve), ErrorCode::RemoteDisabled);

    served.online.store(true, Ordering::SeqCst);
    served.sender.down.store(true, Ordering::SeqCst);
    let approve = served.call(None, Call::WalletApprove(id(&asked))).await;
    assert_eq!(code(approve), ErrorCode::WalletUnavailable);

    assert!(presence.asked().is_empty());
    still_waits(&served, &asked).await;
}

#[tokio::test]
async fn the_engine_with_no_sender_yet_answers_unavailable() {
    let account = Arc::new(Signed::default());
    account.set(Some(built_in()));
    let wallet = wallet::Wallet::new(Arc::new(NoPresence), account, None, Arc::new(|| true));
    let clock = Arc::new(capsule_core::ManualClock::at(NOW));
    let wire = wallet::Wire::new(wallet, Arc::new(wallet::NotLive), clock);
    let ask = Call::WalletRequest(send("1"));
    let Ok(Reply::WalletRequest(asked)) = broker::Wallet::call(&wire, None, ask).await else {
        panic!("not asked");
    };
    let approve = broker::Wallet::call(&wire, None, Call::WalletApprove(asked)).await;
    assert_eq!(code(approve), ErrorCode::WalletUnavailable);
}

#[tokio::test]
async fn a_cancelled_touch_sends_nothing_and_the_request_waits() {
    let cancelled = StandInPresence::answering([Err(PresenceError::Cancelled)]);
    let served = served(Some(built_in()), Arc::new(cancelled));
    let asked = served.ask(None, send("1")).await;
    let approve = served.call(None, Call::WalletApprove(id(&asked))).await;
    assert_eq!(code(approve), ErrorCode::WalletDeclined);
    assert!(served.sender.sent.lock().unwrap().is_empty());
    still_waits(&served, &asked).await;
}

/// A touch that waits until the test lets it through.
struct Held {
    asked: Arc<AtomicBool>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl Presence for Held {
    fn confirm(&self, _: &str) -> Result<(), PresenceError> {
        self.asked.store(true, Ordering::SeqCst);
        let _ = self.release.lock().unwrap().recv();
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_being_approved_is_decided_by_nothing_else() {
    let (release, released) = mpsc::channel();
    let asked_touch = Arc::new(AtomicBool::new(false));
    let held = Held {
        asked: Arc::clone(&asked_touch),
        release: Mutex::new(released),
    };
    let served = Arc::new(served(Some(built_in()), Arc::new(held)));
    let asked = served.ask(None, send("1")).await;
    let approving = {
        let (served, asked) = (Arc::clone(&served), asked.clone());
        tokio::spawn(async move { served.call(None, Call::WalletApprove(id(&asked))).await })
    };
    while !asked_touch.load(Ordering::SeqCst) {
        tokio::task::yield_now().await;
    }
    let decline = served.call(None, Call::WalletDecline(id(&asked))).await;
    assert_eq!(code(decline), ErrorCode::AccountRefused);
    let twice = served.call(None, Call::WalletApprove(id(&asked))).await;
    assert_eq!(code(twice), ErrorCode::AccountRefused);
    release.send(()).unwrap();
    assert!(matches!(approving.await.unwrap(), Ok(Reply::WalletSent(_))));
    assert_eq!(served.sender.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_computer_that_cannot_ask_is_not_a_no_from_the_person() {
    let cannot = PresenceError::Unavailable("no screen".into());
    let served = served(
        Some(built_in()),
        Arc::new(StandInPresence::answering([Err(cannot)])),
    );
    let asked = served.ask(None, send("1")).await;
    let approve = served.call(None, Call::WalletApprove(id(&asked))).await;
    assert_eq!(code(approve), ErrorCode::WalletUnavailable);
    still_waits(&served, &asked).await;
}
