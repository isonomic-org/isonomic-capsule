// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Before a signature that moves money or changes keys, the person is
//! asked; a refusal or a cancel is a plain error and gives nothing to sign
//! with. Anything else is not asked. Hermetic: a stand-in for Touch ID.

use std::sync::Arc;

use wallet::{Effect, Gate, Operation, PresenceError, StandInPresence, WalletError};

fn wallet(presence: &StandInPresence) -> Gate {
    Gate::new(Arc::new(presence.clone()))
}

fn op(effect: Effect, reason: &str) -> Operation {
    Operation {
        effect,
        reason: reason.into(),
        calls: Vec::new(),
    }
}

#[test]
fn money_and_keys_are_asked_and_a_yes_confirms() {
    let presence = StandInPresence::answering([Ok(()), Ok(())]);
    let wallet = wallet(&presence);
    let sent = wallet
        .confirm(op(Effect::MovesMoney, "send 0.5 ETH"))
        .unwrap();
    assert_eq!(sent.effect(), Effect::MovesMoney);
    assert_eq!(
        sent.operation(),
        &op(Effect::MovesMoney, "send 0.5 ETH"),
        "the yes holds the operation it was given for"
    );
    let keys = wallet
        .confirm(op(Effect::ChangesKeys, "add a computer"))
        .unwrap();
    assert_eq!(keys.effect(), Effect::ChangesKeys);
    assert_eq!(presence.asked(), ["send 0.5 ETH", "add a computer"]);
}

#[test]
fn a_refusal_or_a_cancel_signs_nothing_and_says_so() {
    let presence = StandInPresence::answering([
        Err(PresenceError::Refused),
        Err(PresenceError::Cancelled),
        Err(PresenceError::Unavailable("no password is set".into())),
    ]);
    let wallet = wallet(&presence);
    let send = op(Effect::MovesMoney, "send 0.5 ETH");
    let refused = wallet.confirm(send.clone()).unwrap_err();
    assert_eq!(refused, WalletError::NotConfirmed(PresenceError::Refused));
    assert_eq!(
        refused.to_string(),
        "Touch ID or your password didn't confirm it's you, so nothing was signed."
    );
    let cancelled = wallet.confirm(send.clone()).unwrap_err();
    assert_eq!(
        cancelled.to_string(),
        "You cancelled, so nothing was signed."
    );
    let cannot = wallet.confirm(send.clone()).unwrap_err();
    assert_eq!(
        cannot.to_string(),
        "This computer can't ask for Touch ID or your password (no password is set), so \
         nothing was signed."
    );
}

#[test]
fn what_moves_nothing_is_not_asked() {
    let presence = StandInPresence::answering([]);
    let wallet = wallet(&presence);
    let read = wallet.confirm(op(Effect::Neither, "read")).unwrap();
    assert_eq!(read.effect(), Effect::Neither);
    assert!(presence.asked().is_empty());
}

#[tokio::test]
async fn a_blank_reason_asks_with_the_default_one_off_the_runtime() {
    let presence = StandInPresence::answering([Ok(())]);
    let wallet = wallet(&presence);
    wallet
        .confirm_async(op(Effect::MovesMoney, "   "))
        .await
        .unwrap();
    assert_eq!(presence.asked(), [wallet::presence::DEFAULT_REASON]);
}
