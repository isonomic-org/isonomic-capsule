// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Isonomic's built-in wallet (`account.wallet_create`): the person's
//! account is this computer's own ID, signed for by its key, at the ID's
//! address. Nothing goes to a chain to make it.
//!
//! It needs a way back from the start. An email does it as for an email
//! account: the challenge is finished as `email_create` finishes it
//! ([`Emails::create`]), so the sign-in service keeps the account. The
//! recovery kit does it alone, offline, once the person confirmed saving
//! it (`identity.kit_saved`). The record keeps the kind
//! ([`Way::IsonomicWallet`]), so `account.get` reads it after a restart.

use isonomic_proto::account::WalletCreate;
use isonomic_proto::{ErrorCode, WireError};

use crate::email::not_signed_in;
use crate::record::{self, Record};
use crate::{Accounts, Emails, Way};

/// What the person reads when the kit was not confirmed saved first.
pub(crate) const KIT_FIRST: &str = "Save your recovery kit first, then confirm it.";

fn unavailable(why: impl std::fmt::Display) -> WireError {
    WireError::new(ErrorCode::IdentityUnavailable, why.to_string())
}

impl Accounts {
    /// Make the built-in wallet the way `create` says, with the email
    /// sign-in of `emails` for its challenge, and keep it. Blocks.
    pub(crate) fn wallet_create(
        &self,
        create: &WalletCreate,
        emails: Option<&Emails>,
    ) -> Result<Record, WireError> {
        not_signed_in(self)?;
        if create.kit_confirmed && !self.identity.kit_confirmed().map_err(unavailable)? {
            return Err(WireError::new(ErrorCode::AccountRefused, KIT_FIRST));
        }
        match (&create.email_challenge, emails) {
            (Some(challenge), Some(emails)) => emails.create(challenge, Way::IsonomicWallet),
            (Some(_), None) => Err(WireError::new(
                ErrorCode::ServiceUnreachable,
                "This version of Isonomic has no sign-in service for an email yet. Use your \
                 recovery kit instead.",
            )),
            (None, _) if create.kit_confirmed => self.wallet_with_kit(),
            (None, _) => Err(WireError::new(
                ErrorCode::BadRequest,
                "the wallet needs an email or the recovery kit",
            )),
        }
    }

    /// The built-in wallet whose way back is the recovery kit alone.
    fn wallet_with_kit(&self) -> Result<Record, WireError> {
        let _turn = self.chain.turn();
        // Two at once: the first to finish stands.
        not_signed_in(self)?;
        let id = self.identity.person_id().map_err(unavailable)?;
        let kept = Record {
            version: record::VERSION,
            address: id.clone(),
            id,
            wallet: None,
            way: Way::IsonomicWallet,
            email: None,
            on_chain: false,
            signed_in: self.now(),
        };
        self.keep(&kept).map_err(unavailable)?;
        Ok(kept)
    }
}
