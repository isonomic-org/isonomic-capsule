// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing an approved operation and sending it to the chain.
//!
//! The wallet asks [`Sender::ready`] before the person's touch, so nobody
//! is asked to confirm what can't be sent, then hands the [`Confirmed`]
//! operation to [`Sender::send`]: only what the person confirmed is signed.
//!
//! **Not live yet.** Building the account's operation, signing it with this
//! computer's key and handing it to the chain's bundler wait on the bundler
//! and on the identity library's signing of an operation digest. Until a
//! sender for them exists, the engine's is [`NotLive`]: every approval
//! answers `wallet_unavailable` and the request waits on.

use crate::gate::Confirmed;

/// Why an operation was not sent. Nothing was signed, or nothing signed
/// left this computer, so the request can be approved again.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    /// This engine has no way to send yet.
    #[error("Sending from the wallet isn't available yet. Nothing was sent.")]
    NotLive,
    /// The chain or its bundler can't be reached, or refused it.
    #[error("The chain can't take it now ({0}). Nothing was sent; try again.")]
    Unavailable(String),
}

/// Signs and sends confirmed operations.
pub trait Sender: Send + Sync {
    /// Whether an operation could be sent now.
    fn ready(&self) -> Result<(), SendError>;

    /// Sign the operation the person confirmed and send it. Blocks until
    /// the chain has it: call it off the runtime. Gives the operation's id.
    fn send(&self, confirmed: Confirmed) -> Result<String, SendError>;
}

/// The engine's sender until the chain's bundler is live.
pub struct NotLive;

impl Sender for NotLive {
    fn ready(&self) -> Result<(), SendError> {
        Err(SendError::NotLive)
    }

    fn send(&self, _: Confirmed) -> Result<String, SendError> {
        Err(SendError::NotLive)
    }
}
