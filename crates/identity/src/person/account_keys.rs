// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! This computer's keys for a wallet's account on a chain. They are made for
//! that alone and are not the ID's own: the chain knows the computer by
//! them, whatever happens to the ID in this Capsule.

use id_core::{KeyAlg, PublicKey, Signer};
use id_eth::Address;

use super::{key, IdentityError, LinkError, Person};

/// The public halves. The private ones stay in the key store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountKeys {
    pub device: PublicKey,
    /// What others seal to for this computer.
    pub encryption: PublicKey,
    /// The key that changes this computer's keys later.
    pub rotation: PublicKey,
}

impl Person {
    /// The keys of the set numbered `set`, made now if there are none. Named
    /// by the Capsule, never by the wallet or the account.
    pub fn account_keys(&self, set: u32) -> Result<AccountKeys, IdentityError> {
        let keys = self.backend()?.keys;
        let public = |what: &str| {
            let label = self.label_at(1, &format!("chain-account-{set}-{what}"));
            Ok::<_, IdentityError>(key(&keys, &label, KeyAlg::P256)?.public_key())
        };
        Ok(AccountKeys {
            device: public("device")?,
            encryption: public("encryption")?,
            rotation: public("rotation")?,
        })
    }

    /// Whether `wallet` may sign in on this computer: its ID is no email
    /// account and no other wallet's.
    pub fn takes_wallet(&self, wallet: &Address) -> Result<(), LinkError> {
        self.get()?;
        let _kit = self.kit_lock();
        self.own_wallet_log(wallet).map(drop)
    }

    /// Whether this computer may go into an account that has other
    /// computers: no app has data here.
    pub fn may_join(&self) -> Result<(), LinkError> {
        Ok(self.unused()?)
    }
}
