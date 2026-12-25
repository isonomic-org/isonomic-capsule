// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Isonomic wallet in the engine: the person's account shown as a
//! wallet. Off the chain for now.
//!
//! - **The person is here** ([`Gate::confirm`]): before any signature
//!   that moves money or changes the account's keys, the engine asks for
//!   Touch ID or the Mac's password ([`presence`]). A refusal or a cancel
//!   is an error and nothing is signed. What signs takes the
//!   [`Confirmed`] this gives, so it cannot be skipped by mistake.
//!
//! Not here yet: building an operation, signing it and sending it to a
//! bundler, which wait on the chain's bundler; sponsored creation; the
//! operations' states. Keys are never exported: there is no call for it.

pub mod gate;
#[cfg(target_os = "macos")]
mod macos;
pub mod presence;

pub use gate::{Confirmed, Effect, Gate, Operation};
pub use presence::{system_presence, NoPresence, Presence, PresenceError, StandInPresence};

/// Why an operation was not confirmed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WalletError {
    #[error(transparent)]
    NotConfirmed(#[from] PresenceError),
}
