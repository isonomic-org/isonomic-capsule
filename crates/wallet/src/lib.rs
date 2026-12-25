// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Isonomic wallet in the engine: the person's account shown as a
//! wallet. Off the chain for now.
//!
//! - **What the wallet is** ([`Wallet::get`]): its address, whether the
//!   account exists on the chain yet, and its balance. The address comes
//!   from [`address`]; the chain is read over JSON-RPC ([`rpc`]). The
//!   fields are the ones the SDK's `wallet.get` is to answer with
//!   (`{ address, on_chain, balance }`); serving that call is a thin layer
//!   once the SDK has it.
//! - **The person is here** ([`Gate::confirm`]): before any signature
//!   that moves money or changes the account's keys, the engine asks for
//!   Touch ID or the Mac's password ([`presence`]). A refusal or a cancel
//!   is an error and nothing is signed. What signs takes the
//!   [`Confirmed`] this gives, so it cannot be skipped by mistake.
//!
//! Not here yet: building an operation, signing it and sending it to a
//! bundler, which wait on the chain's bundler; sponsored creation; the
//! operations' states. Keys are never exported: there is no call for it.

pub mod address;
pub mod gate;
#[cfg(target_os = "macos")]
mod macos;
pub mod presence;
pub mod rpc;

use std::sync::Arc;

pub use address::{AccountAddress, AddressSource, FixedAddress, WalletAddress};
pub use gate::{Confirmed, Effect, Gate, Operation};
pub use presence::{system_presence, NoPresence, Presence, PresenceError, StandInPresence};
pub use rpc::{Rpc, RpcError, ENV_RPC};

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
    /// Not signed in, or signed in with email: the address the account's
    /// first record gives is not computed yet ([`address`]).
    #[error("This computer has no wallet address yet.")]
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
    address: Arc<dyn AddressSource>,
    chain: Option<Rpc>,
    network: Network,
}

impl Wallet {
    pub fn new(
        presence: Arc<dyn Presence>,
        address: Arc<dyn AddressSource>,
        chain: Option<Rpc>,
        network: Network,
    ) -> Self {
        Self {
            gate: Gate::new(presence),
            address,
            chain,
            network,
        }
    }

    /// The wallet's address, read from the Capsule only.
    pub fn address(&self) -> Result<WalletAddress, WalletError> {
        self.address
            .address()
            .map_err(WalletError::Account)?
            .ok_or(WalletError::NoAddress)
    }

    /// The address, and what the chain says of it when it may be read.
    pub async fn get(&self) -> Result<WalletView, WalletError> {
        let address = self.address()?;
        let Some(chain) = self.chain.as_ref().filter(|_| (self.network)()) else {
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
