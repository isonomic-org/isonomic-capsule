// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `wallet.get`, `request`, `pending`, `result`, `decline` and `activity`:
//! who reaches what, the window's sheet, and what a sign-out leaves.

mod support;

use std::sync::Arc;

use isonomic_proto::wallet::{Read, WalletChangeKind};
use isonomic_proto::{Call, ErrorCode, Reply};
use support::*;
use wallet::{NoPresence, MAX_WAITING};

#[tokio::test]
async fn nobody_signed_in_has_no_wallet_to_show_or_ask() {
    let served = served(None, Arc::new(NoPresence));
    let get = served.call(None, Call::WalletGet(Read {})).await;
    assert_eq!(code(get), ErrorCode::AccountRefused);
    let asked = served.call(Some(APP), Call::WalletRequest(send("1"))).await;
    assert_eq!(code(asked), ErrorCode::AccountRefused);
}

#[tokio::test]
async fn a_wallet_with_no_chain_set_up_shows_its_address_and_no_balance() {
    let served = served(Some(phone()), Arc::new(NoPresence));
    let Ok(Reply::Wallet(shown)) = served.call(None, Call::WalletGet(Read {})).await else {
        panic!("no wallet");
    };
    assert_eq!(shown.address, ADDRESS);
    assert!(!shown.on_chain);
    assert_eq!((shown.balance, shown.key_store), (None, None));
}

#[tokio::test]
async fn the_built_in_wallet_has_no_address_until_the_chain_gives_one() {
    let served = served(Some(built_in()), Arc::new(NoPresence));
    let get = served.call(None, Call::WalletGet(Read {})).await;
    assert_eq!(code(get), ErrorCode::WalletUnavailable);
}

#[tokio::test]
async fn a_malformed_request_is_refused_before_anything_else() {
    let served = served(None, Arc::new(NoPresence));
    let mut request = send("01");
    request.reason = "Pay".into();
    let asked = served.call(Some(APP), Call::WalletRequest(request)).await;
    assert_eq!(code(asked), ErrorCode::BadRequest);
    let result = served.call(Some(APP), Call::WalletResult(id(""))).await;
    assert_eq!(code(result), ErrorCode::BadRequest);
}

#[tokio::test]
async fn a_request_waits_on_the_sheet_until_the_window_declines_it() {
    let served = served(Some(phone()), Arc::new(NoPresence));
    let mut changes = served.changes();
    let asked = served.ask(Some(APP), send("10000000000000000")).await;
    let heard = changes.recv().await.unwrap();
    assert_eq!(heard.what, WalletChangeKind::RequestWaiting);
    assert_eq!(heard.request.as_deref(), Some(asked.as_str()));

    let Ok(Reply::WalletPending(sheet)) = served.call(None, Call::WalletPending(Read {})).await
    else {
        panic!("no sheet");
    };
    let [shown] = sheet.requests.as_slice() else {
        panic!("{sheet:?}");
    };
    assert_eq!(shown.app.as_ref().map(|a| a.as_str()), Some(APP));
    assert_eq!(shown.reason, "Pay for the order");
    assert_eq!(shown.summary, "Send 0.01 ETH to 0x0000…11ce");
    assert_eq!(shown.fee, None);

    let waiting = served.call(Some(APP), Call::WalletResult(id(&asked)));
    let decline = served.call(None, Call::WalletDecline(id(&asked)));
    let (result, declined) = tokio::join!(waiting, decline);
    assert!(matches!(declined, Ok(Reply::Done {})));
    assert_eq!(code(result), ErrorCode::WalletDeclined);
    assert_eq!(
        changes.recv().await.unwrap().what,
        WalletChangeKind::RequestEnded
    );

    // Decided once; its asker hears the same answer again.
    let again = served.call(None, Call::WalletDecline(id(&asked))).await;
    assert_eq!(code(again), ErrorCode::AccountRefused);
    let result = served.call(Some(APP), Call::WalletResult(id(&asked))).await;
    assert_eq!(code(result), ErrorCode::WalletDeclined);
    let Ok(Reply::WalletPending(sheet)) = served.call(None, Call::WalletPending(Read {})).await
    else {
        panic!("no sheet");
    };
    assert!(sheet.requests.is_empty());
}

#[tokio::test]
async fn an_app_reaches_only_its_own_requests() {
    let served = served(Some(phone()), Arc::new(NoPresence));
    let mine = served.ask(Some(APP), send("1")).await;
    let other = served.call(Some("com.example.other"), Call::WalletResult(id(&mine)));
    assert_eq!(code(other.await), ErrorCode::NotFound);
    let unknown = served.call(Some(APP), Call::WalletResult(id("req-unknown")));
    assert_eq!(code(unknown.await), ErrorCode::NotFound);
    // The window reaches every request, its own Send included.
    let sent_by_window = served.ask(None, send("2")).await;
    served
        .call(None, Call::WalletDecline(id(&mine)))
        .await
        .unwrap();
    let result = served.call(None, Call::WalletResult(id(&mine))).await;
    assert_eq!(code(result), ErrorCode::WalletDeclined);
    let theirs = served.call(Some(APP), Call::WalletResult(id(&sent_by_window)));
    assert_eq!(code(theirs.await), ErrorCode::NotFound);
}

#[tokio::test]
async fn an_asker_has_only_so_many_requests_waiting_at_once() {
    let served = served(Some(phone()), Arc::new(NoPresence));
    for _ in 0..MAX_WAITING {
        served.ask(Some(APP), send("1")).await;
    }
    let over = served.call(Some(APP), Call::WalletRequest(send("1"))).await;
    assert_eq!(code(over), ErrorCode::RateLimited);
    // Another asker is not held back by this one.
    served.ask(None, send("1")).await;
}

#[tokio::test]
async fn signing_out_declines_what_waits_and_forgets_the_rest() {
    let served = served(Some(phone()), Arc::new(NoPresence));
    let asked = served.ask(Some(APP), send("1")).await;
    let waiting = served.call(Some(APP), Call::WalletResult(id(&asked)));
    let sign_out = async {
        tokio::task::yield_now().await;
        served.sign_out();
    };
    let (result, ()) = tokio::join!(waiting, sign_out);
    assert_eq!(code(result), ErrorCode::WalletDeclined);
    let Ok(Reply::WalletPending(sheet)) = served.call(None, Call::WalletPending(Read {})).await
    else {
        panic!("no sheet");
    };
    assert!(sheet.requests.is_empty());
    let gone = served.call(Some(APP), Call::WalletResult(id(&asked))).await;
    assert_eq!(code(gone), ErrorCode::NotFound);
}

#[tokio::test]
async fn another_account_signed_in_starts_with_none_of_the_last_ones() {
    let served = served(Some(phone()), Arc::new(NoPresence));
    let asked = served.ask(Some(APP), send("1")).await;
    let waiting = served.call(Some(APP), Call::WalletResult(id(&asked)));
    // Another account, with no sign-out between: the next call sees it.
    let switch = async {
        tokio::task::yield_now().await;
        served.account.set(Some(built_in()));
        served.call(None, Call::WalletPending(Read {})).await
    };
    let (result, sheet) = tokio::join!(waiting, switch);
    assert_eq!(code(result), ErrorCode::WalletDeclined);
    let Ok(Reply::WalletPending(sheet)) = sheet else {
        panic!("no sheet");
    };
    assert!(sheet.requests.is_empty());
}

#[tokio::test]
async fn only_so_many_calls_wait_on_one_request() {
    let served = served(Some(phone()), Arc::new(NoPresence));
    let asked = served.ask(Some(APP), send("1")).await;
    let waits: Vec<_> = (0..wallet::MAX_WAITERS)
        .map(|_| served.call(Some(APP), Call::WalletResult(id(&asked))))
        .collect();
    let over = async {
        tokio::task::yield_now().await;
        let over = served.call(Some(APP), Call::WalletResult(id(&asked))).await;
        served
            .call(None, Call::WalletDecline(id(&asked)))
            .await
            .unwrap();
        over
    };
    let (answers, over) = tokio::join!(futures_util::future::join_all(waits), over);
    assert_eq!(code(over), ErrorCode::RateLimited);
    for answer in answers {
        assert_eq!(code(answer), ErrorCode::WalletDeclined);
    }
}
