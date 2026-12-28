// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The account as something other than a sign-in needs it: this
//! computer's place in it, and its owner phone wallet (the wallet that
//! signed the person in and owns the account) with the chain its word
//! names.

use identity::{IdentityError, WalletAddress};

use crate::{Accounts, Way};

/// The owner phone wallet of the account this computer is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub wallet: WalletAddress,
    /// The chain a wallet's word names, as the sign-in service says.
    pub chain_id: u64,
}

impl Accounts {
    /// This computer's place in its account, or in its own ID before it
    /// signs in to one. Blocks on the key store.
    pub fn member(&self) -> Result<identity::Member, IdentityError> {
        self.identity.member()
    }

    /// The owner phone wallet, if the person signed in with one: none for
    /// an email account, the built-in wallet, an account on a chain, or
    /// a build that reaches no sign-in service. Blocks on the key store.
    pub fn owner(&self) -> Result<Option<Owner>, IdentityError> {
        let Some(account) = self.account()? else {
            return Ok(None);
        };
        let (Way::Wallet, Some(logs)) = (account.way, self.logs.as_deref()) else {
            return Ok(None);
        };
        if crate::chain::signed_in(&self.root).is_some() {
            return Ok(None);
        }
        Ok(self.identity.wallet()?.map(|(_, wallet)| Owner {
            wallet,
            chain_id: logs.chain(),
        }))
    }
}
