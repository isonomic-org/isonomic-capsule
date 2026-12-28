// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The wallet linked to the person's ID, for the engine's account sign-in.
//! The entry in the key log is [`crate::Person::link_wallet`]'s.

use crate::{AccountKeys, IdentityError, IdentityService, LinkError, WalletAsk, WalletLogs};

/// A wallet's 20-byte address.
pub type WalletAddress = id_eth::Address;

impl IdentityService {
    /// The person's ID, made now if there is none. May block on the key
    /// store.
    pub fn person_id(&self) -> Result<String, IdentityError> {
        let (id, created) = self.0.person.get()?;
        if created {
            // Apps approved before the ID existed get their grants.
            self.0.fill_in()?;
        }
        Ok(id.as_str().to_string())
    }

    /// The person's ID and the wallet its key log binds, if it has both.
    /// Reads the log, never the key store.
    pub fn wallet(&self) -> Result<Option<(String, WalletAddress)>, IdentityError> {
        let found = self.0.person.wallet()?;
        Ok(found.map(|(id, address)| (id.as_str().to_string(), address)))
    }

    /// What `wallet` is to sign to sign in on this computer
    /// ([`crate::Person::wallet_ask`]). May block on the key store and on
    /// `logs`.
    pub fn wallet_ask(
        &self,
        logs: Option<&dyn WalletLogs>,
        wallet: &WalletAddress,
    ) -> Result<WalletAsk, LinkError> {
        self.person_id()?;
        self.0.person.wallet_ask(logs, wallet)
    }

    /// Sign in with the wallet's signature `proof` over what `ask` says, and
    /// give the ID, which is the person's from here on. May block on the key
    /// store and on `logs`. `go` is asked last, before anything is written.
    pub fn wallet_sign_in(
        &self,
        ask: WalletAsk,
        proof: &[u8],
        logs: Option<&dyn WalletLogs>,
        go: &dyn Fn() -> Result<(), String>,
    ) -> Result<String, LinkError> {
        let elsewhere = ask.elsewhere();
        let id = self.0.person.wallet_sign_in(ask, proof, logs, go)?;
        if elsewhere {
            self.0.joined();
        }
        Ok(id.as_str().to_string())
    }

    /// This computer's keys for a wallet's account on a chain, the set
    /// numbered `set`, made now if there are none. May block on the key store.
    pub fn account_keys(&self, set: u32) -> Result<AccountKeys, IdentityError> {
        self.0.person.account_keys(set)
    }

    /// Whether `wallet` may sign in on this computer
    /// ([`crate::Person::takes_wallet`]).
    pub fn takes_wallet(&self, wallet: &WalletAddress) -> Result<(), LinkError> {
        self.person_id()?;
        self.0.person.takes_wallet(wallet)
    }

    /// Forget the account joined beside the own ID, if any; the own ID, its
    /// apps and their data are not touched. True if there was one.
    pub fn leave_beside(&self) -> Result<bool, IdentityError> {
        self.0.person.leave_beside()
    }

    /// Whether this computer may go into an account that has other computers.
    pub fn may_join(&self) -> Result<(), LinkError> {
        self.0.person.may_join()
    }

    /// This computer's place in its account, or in its local ID: the key
    /// log, this computer's key in it, and when each computer came in.
    pub fn member(&self) -> Result<crate::Member, IdentityError> {
        self.person_id()?;
        self.0.person.member()
    }

    /// The computers in the account, or the one of a local ID, oldest
    /// first: each key's fingerprint, when it was added, and whether it is
    /// this computer's.
    pub fn computers(&self) -> Result<Vec<(String, u64, bool)>, IdentityError> {
        self.person_id()?;
        self.0.person.computers()
    }

    /// Read the wallet account from `logs`: keep a longer key log here, and
    /// give each computer that joined since the last look to `tell`, which
    /// says whether it was told. Gives how many were told. May block on the
    /// key store and on `logs`.
    pub fn wallet_catch_up(
        &self,
        logs: &dyn WalletLogs,
        tell: &mut dyn FnMut(&iam_email_login::NewComputer) -> bool,
    ) -> Result<usize, LinkError> {
        self.0.person.wallet_catch_up(logs, tell)
    }

    /// Where this computer holds the ID's keys, if the key store has said
    /// (it is written when the store is first opened). Never opens it.
    pub fn key_place(&self) -> Option<crate::KeyPlace> {
        self.0.person.key_place()
    }
}
