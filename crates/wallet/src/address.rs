// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The wallet's address on the chain: a [`WalletAddress`], read and shown
//! as the account crate does ([`account::parse_address`],
//! [`account::show_address`]).
//!
//! **Where it comes from, for now.** The account this computer is signed in
//! to ([`AccountAddress`]), when its address is a chain address: a wallet's
//! account. An email account's address is still its Isonomic ID, which is
//! not a chain address, and a computer not signed in has none; both have
//! no wallet address yet.
//!
//! **The seam.** The built-in wallet's address is the one the account
//! contract's factory gives for the account's first record (its genesis):
//! known before anything is on the chain. The identity library is to give
//! that record for a P-256-only person account, and the address for it
//! (`getAddress(genesis)`). Once it does, an [`AddressSource`] that computes
//! it from this computer's ID replaces [`AccountAddress`]; nothing else in
//! the wallet changes.

use std::sync::Arc;

pub use account::WalletAddress;

/// Gives the wallet's address. Reads the Capsule only: no key store, no
/// network.
pub trait AddressSource: Send + Sync {
    /// The address, or none while this computer has no wallet address.
    fn address(&self) -> Result<Option<WalletAddress>, String>;
}

/// The address of the account this computer is signed in to, when it is a
/// chain address.
pub struct AccountAddress(pub Arc<account::Accounts>);

impl AddressSource for AccountAddress {
    fn address(&self) -> Result<Option<WalletAddress>, String> {
        let signed_in = self.0.account().map_err(|e| e.to_string())?;
        Ok(signed_in.and_then(|account| account::parse_address(&account.address)))
    }
}

/// A fixed address, or none, for tests and for a caller that already
/// knows it.
pub struct FixedAddress(pub Option<WalletAddress>);

impl AddressSource for FixedAddress {
    fn address(&self) -> Result<Option<WalletAddress>, String> {
        Ok(self.0)
    }
}
