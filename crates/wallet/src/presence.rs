// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Is the person at this computer? Asked before a signature that moves
//! money or changes the account's keys.
//!
//! The key in the secure chip does not ask for Touch ID itself: it also
//! signs ordinary things (grants, data) and would ask all day. So for now
//! the engine asks, in software, and signs only after a yes. Having the
//! chip enforce it needs a second key per computer kept for the wallet,
//! a later change to the account contract.
//!
//! On a Mac the question is LocalAuthentication's: Touch ID where the Mac
//! has it, the Mac's login password otherwise or instead ([`crate::macos`]).
//! Elsewhere there is no way to ask yet, and the answer is
//! [`PresenceError::Unavailable`]: nothing is signed.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Why the person was not confirmed present. Each says that nothing was
/// signed, in words the window shows as written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PresenceError {
    /// Touch ID or the password was tried, and did not match.
    #[error("Touch ID or your password didn't confirm it's you, so nothing was signed.")]
    Refused,
    /// The person, or the system, cancelled the question.
    #[error("You cancelled, so nothing was signed.")]
    Cancelled,
    /// This computer cannot ask: no Touch ID and no password set, a
    /// session with no screen, or a system without a way to ask yet.
    #[error("This computer can't ask for Touch ID or your password ({0}), so nothing was signed.")]
    Unavailable(String),
}

/// Asks the person to confirm they are here. Blocks until they answer:
/// call it off the async runtime.
pub trait Presence: Send + Sync {
    /// `reason` finishes the sentence the system shows: "Isonomic is
    /// trying to <reason>." It is never empty.
    fn confirm(&self, reason: &str) -> Result<(), PresenceError>;
}

/// What is asked when the caller gives no reason.
pub const DEFAULT_REASON: &str = "confirm a change to your Isonomic wallet";

/// `reason`, or [`DEFAULT_REASON`] when it is blank: the system refuses an
/// empty reason outright.
pub fn reason_or_default(reason: &str) -> &str {
    match reason.trim() {
        "" => DEFAULT_REASON,
        given => given,
    }
}

/// The way this computer asks: LocalAuthentication on a Mac, and none
/// elsewhere yet.
pub fn system_presence() -> Arc<dyn Presence> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(crate::macos::MacPresence)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(NoPresence)
    }
}

/// A computer with no way to ask: every question is unavailable.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoPresence;

impl Presence for NoPresence {
    fn confirm(&self, _reason: &str) -> Result<(), PresenceError> {
        Err(PresenceError::Unavailable(
            "this system has no way to ask yet".into(),
        ))
    }
}

/// A stand-in for tests: answers from a script, in order, and records each
/// reason asked. With the script used up, every question is cancelled.
#[derive(Debug, Default, Clone)]
pub struct StandInPresence {
    inner: Arc<Mutex<StandIn>>,
}

#[derive(Debug, Default)]
struct StandIn {
    answers: VecDeque<Result<(), PresenceError>>,
    asked: Vec<String>,
}

impl StandInPresence {
    /// A stand-in that gives `answers`, in order.
    pub fn answering(answers: impl IntoIterator<Item = Result<(), PresenceError>>) -> Self {
        let stand_in = Self::default();
        stand_in.lock().answers.extend(answers);
        stand_in
    }

    /// Every reason asked so far.
    pub fn asked(&self) -> Vec<String> {
        self.lock().asked.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StandIn> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Presence for StandInPresence {
    fn confirm(&self, reason: &str) -> Result<(), PresenceError> {
        let mut inner = self.lock();
        inner.asked.push(reason.to_string());
        inner
            .answers
            .pop_front()
            .unwrap_or(Err(PresenceError::Cancelled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_reason_asks_the_default_one() {
        assert_eq!(reason_or_default("  "), DEFAULT_REASON);
        assert_eq!(reason_or_default(" send 1 ETH "), "send 1 ETH");
    }

    #[test]
    fn the_stand_in_answers_in_order_then_cancels() {
        let presence = StandInPresence::answering([Ok(()), Err(PresenceError::Refused)]);
        assert_eq!(presence.confirm("a"), Ok(()));
        assert_eq!(presence.confirm("b"), Err(PresenceError::Refused));
        assert_eq!(presence.confirm("c"), Err(PresenceError::Cancelled));
        assert_eq!(presence.asked(), ["a", "b", "c"]);
    }

    #[test]
    fn a_system_without_a_way_to_ask_signs_nothing() {
        let refused = NoPresence.confirm("send").unwrap_err();
        assert!(matches!(refused, PresenceError::Unavailable(_)));
        assert!(refused.to_string().ends_with("so nothing was signed."));
    }
}
