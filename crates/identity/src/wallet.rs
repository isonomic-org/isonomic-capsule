// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The wallet linked to the person's ID, for the engine's account sign-in.
//! The entry in the key log is [`crate::Person::link_wallet`]'s.

use crate::{IdentityError, IdentityService, LinkError};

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

    /// Link the wallet at `address`, whose signature over the person's ID
    /// is `proof`, and give that ID. May block on the key store. `go` is
    /// asked last, before anything is written.
    pub fn link_wallet(
        &self,
        address: &WalletAddress,
        proof: &[u8],
        go: &dyn Fn() -> Result<(), String>,
    ) -> Result<String, LinkError> {
        self.person_id()?;
        let id = self.0.person.link_wallet(address, proof, go)?;
        Ok(id.as_str().to_string())
    }
}
