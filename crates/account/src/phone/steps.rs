// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the window is shown of a phone wallet's pairing: the pairing, and
//! its states, each with its step.

use walletconnect::Pairing;

use crate::Account;

/// A pairing for the window to show.
#[derive(Clone, PartialEq, Eq)]
pub struct PhonePairing {
    pub session: String,
    /// The `wc:` address to draw as a QR code. It holds the pairing's key:
    /// show it, never log it.
    pub uri: String,
    /// In Unix seconds.
    pub expires_at: u64,
    pub computer_name: String,
    /// This computer's key's fingerprint, as `account.devices` gives it.
    pub fingerprint: String,
}

/// A pairing made, and what the window is shown of it.
pub(super) struct Paired {
    pub pairing: Pairing,
    pub computer_name: String,
    pub fingerprint: String,
}

impl Paired {
    pub fn shown(&self, session: String) -> PhonePairing {
        PhonePairing {
            session,
            uri: self.pairing.uri(),
            expires_at: self.pairing.expires_at,
            computer_name: self.computer_name.clone(),
            fingerprint: self.fingerprint.clone(),
        }
    }
}

impl std::fmt::Debug for PhonePairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The address holds the pairing's key.
        f.debug_struct("PhonePairing")
            .field("session", &self.session)
            .field("expires_at", &self.expires_at)
            .field("computer_name", &self.computer_name)
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

/// Where a phone wallet's sign-in stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneStatus {
    Waiting,
    Connected {
        wallet: String,
        wallet_name: String,
    },
    /// The wallet was asked to sign.
    Signing,
    Done {
        account: Account,
        /// The wallet's address. The account's is in `account`: never
        /// derive one from the other.
        wallet: String,
    },
    Declined,
    Expired,
    Refused {
        why: String,
    },
}

impl PhoneStatus {
    /// Whether no later state comes.
    pub fn ended(&self) -> bool {
        !matches!(self, Self::Waiting | Self::Connected { .. } | Self::Signing)
    }
}

/// One state of a pairing and its step, counted from 1 (`Waiting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneStep {
    pub step: u32,
    pub state: PhoneStatus,
}

/// The state a status asks for, if it is there yet: the latest for no
/// `after`, otherwise step `after + 1`, or the last once the pairing has
/// ended without reaching it.
pub(super) fn step(states: &[PhoneStatus], after: Option<u32>) -> Option<PhoneStep> {
    let last = states.len().checked_sub(1)?;
    let at = match after.map(|after| after as usize) {
        None => last,
        Some(after) if after <= last => after,
        Some(_) if states[last].ended() => last,
        Some(_) => return None,
    };
    let state = states[at].clone();
    Some(PhoneStep {
        step: u32::try_from(at + 1).unwrap_or(u32::MAX),
        state,
    })
}
