// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Isonomic wallet in the engine: the person's account shown as a
//! wallet, and the `wallet.*` calls ([`Wire`]).
//!
//! - **What the wallet is** ([`Wallet::get`]): its address, whether the
//!   account exists on the chain yet, and its balance. The account comes
//!   from [`address`]; the chain is read over JSON-RPC ([`rpc`]).
//! - **What is asked of the person** ([`Wire`]): apps and the window ask,
//!   the window approves or declines, and the asker hears the outcome. The
//!   requests and what was sent are kept in the wallet's book, and each
//!   change is told to the window (`wallet_change`).
//! - **The person is here** ([`Gate::confirm`]): before any signature
//!   that moves money or changes the account's keys, the engine asks for
//!   Touch ID or the Mac's password ([`presence`]). A refusal or a cancel
//!   is an error and nothing is signed. What signs takes the
//!   [`Confirmed`] this gives, so it cannot be skipped by mistake.
//! - **Sending** ([`Sender`]): signing what the person confirmed and
//!   handing it to the chain. Not live yet ([`NotLive`]): it waits on the
//!   chain's bundler. Keys are never exported: there is no call for it.

pub mod address;
mod book;
pub mod gate;
#[cfg(target_os = "macos")]
mod macos;
pub mod presence;
pub mod rpc;
pub mod send;
pub mod summary;
mod wire;

use std::sync::Arc;

pub use address::{AccountSource, FixedHolder, Holder, SignedInAccount, WalletAddress};
pub use book::{KEEP_DECIDED, MAX_WAITERS, MAX_WAITING};
pub use gate::{Confirmed, Effect, Gate, Operation};
pub use presence::{system_presence, NoPresence, Presence, PresenceError, StandInPresence};
pub use rpc::{Rpc, RpcError, ENV_RPC};
pub use send::{NotLive, SendError, Sender};
pub use wire::Wire;

/// What the person reads while "Only this device" is on.
pub const REMOTE_OFF: &str = "\"Only this device\" is on. Turn it off to use the wallet.";

/// What the wallet is now. `None` is "not read": the chain is not set up
/// on this computer, or "Only this device" is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletView {
    pub address: WalletAddress,
    /// Whether the account's contract is deployed at the address.
    pub on_chain: Option<bool>,
    /// The balance in wei, as a decimal string.
    pub balance: Option<String>,
}

/// Why the wallet could not be shown or an operation was not confirmed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WalletError {
    /// Nobody is signed in on this computer.
    #[error("Sign in to use the wallet.")]
    NotSignedIn,
    /// Signed in with email, or with the built-in wallet: the address the
    /// account's first record gives is not computed yet ([`address`]).
    #[error("This account has no wallet address yet.")]
    NoAddress,
    #[error("Isonomic couldn't read this computer's account ({0}).")]
    Account(String),
    #[error(transparent)]
    Chain(#[from] RpcError),
    #[error(transparent)]
    NotConfirmed(#[from] PresenceError),
}

/// Whether the network may be used now ("Only this device" is off).
pub type Network = Arc<dyn Fn() -> bool + Send + Sync>;

/// The wallet of this computer's account.
pub struct Wallet {
    gate: Gate,
    account: Arc<dyn AccountSource>,
    chain: Option<Rpc>,
    network: Network,
}

impl Wallet {
    pub fn new(
        presence: Arc<dyn Presence>,
        account: Arc<dyn AccountSource>,
        chain: Option<Rpc>,
        network: Network,
    ) -> Self {
        Self {
            gate: Gate::new(presence),
            account,
            chain,
            network,
        }
    }

    /// The account the wallet belongs to, read from the Capsule only; none
    /// while nobody is signed in.
    pub fn holder(&self) -> Result<Option<Holder>, WalletError> {
        self.account.holder().map_err(WalletError::Account)
    }

    /// The wallet's address, read from the Capsule only.
    pub fn address(&self) -> Result<WalletAddress, WalletError> {
        let holder = self.holder()?.ok_or(WalletError::NotSignedIn)?;
        holder.address.ok_or(WalletError::NoAddress)
    }

    /// Whether the network may be used now ("Only this device" is off).
    pub fn online(&self) -> bool {
        (self.network)()
    }

    /// The address, and what the chain says of it when it may be read.
    pub async fn get(&self) -> Result<WalletView, WalletError> {
        let address = self.address()?;
        let Some(chain) = self.chain.as_ref().filter(|_| self.online()) else {
            return Ok(WalletView {
                address,
                on_chain: None,
                balance: None,
            });
        };
        let (code, balance) = tokio::join!(chain.has_code(&address), chain.balance(&address));
        Ok(WalletView {
            address,
            on_chain: Some(code?),
            balance: Some(balance?),
        })
    }

    /// The check before what moves money or changes keys.
    pub fn gate(&self) -> &Gate {
        &self.gate
    }
}
