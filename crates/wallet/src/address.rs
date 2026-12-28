// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whose wallet it is: the account this computer is signed in to
//! ([`Holder`]), with its address on the chain, a [`WalletAddress`] read
//! and shown as the account crate does ([`account::parse_address`],
//! [`account::show_address`]).
//!
//! **Where the address comes from, for now.** The account's own address,
//! when it is a chain address: a wallet's account. An email account's
//! address, and the built-in wallet's, is still its Isonomic ID, which is
//! not a chain address: they have no wallet address yet.
//!
//! **The seam.** The built-in wallet's address is the one the account
//! contract's factory gives for the account's first record (its genesis):
//! known before anything is on the chain. The identity library is to give
//! that record for a P-256-only person account, and the address for it
//! (`getAddress(genesis)`). Once it does, [`SignedInAccount`] computes it
//! from this computer's ID; nothing else in the wallet changes.

use std::sync::Arc;

pub use account::WalletAddress;
use account::Way;
use isonomic_proto::account::KeyStore;

/// The account the wallet belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    /// The account's own address, as the account crate keeps it: what
    /// tells one account from the next on this computer.
    pub account: String,
    /// Its address on the chain; none while it has none yet.
    pub address: Option<WalletAddress>,
    /// Isonomic's built-in wallet, signed for by this computer's key: the
    /// only one that signs on this computer for now.
    pub built_in: bool,
    /// Where this computer keeps the key that signs, for the built-in
    /// wallet when it is in a key store.
    pub key_store: Option<KeyStore>,
}

/// Gives the account the wallet belongs to. Reads the Capsule only: no
/// key store, no network.
pub trait AccountSource: Send + Sync {
    /// The account, or none while nobody is signed in on this computer.
    fn holder(&self) -> Result<Option<Holder>, String>;
}

/// The account this computer is signed in to.
pub struct SignedInAccount(pub Arc<account::Accounts>);

impl AccountSource for SignedInAccount {
    fn holder(&self) -> Result<Option<Holder>, String> {
        let signed_in = self.0.account().map_err(|e| e.to_string())?;
        Ok(signed_in.map(|account| {
            let built_in = account.way == Way::IsonomicWallet;
            let key_store = self.0.key_place().and_then(account::key_store);
            Holder {
                address: account::parse_address(&account.address),
                account: account.address,
                built_in,
                key_store: key_store.filter(|_| built_in),
            }
        }))
    }
}

/// A fixed account, or none, for tests and for a caller that already
/// knows it.
pub struct FixedHolder(pub Option<Holder>);

impl FixedHolder {
    /// A wallet account of its own at `address`, as a phone wallet's.
    pub fn at(address: Option<WalletAddress>) -> Self {
        Self(Some(Holder {
            account: address.map_or_else(String::new, |a| account::show_address(&a)),
            address,
            built_in: false,
            key_store: None,
        }))
    }
}

impl AccountSource for FixedHolder {
    fn holder(&self) -> Result<Option<Holder>, String> {
        Ok(self.0.clone())
    }
}
