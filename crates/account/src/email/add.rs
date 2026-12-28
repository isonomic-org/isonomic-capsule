// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet account adds an email address (`account.email_add_*`): the
//! same code step as signing in, then the address is registered with the
//! account at the sign-in service and kept here (`record::added_email`). A
//! new computer then finds the account with a code to it, and the wallet
//! lets that computer in. The code alone lets no computer in.
//!
//! The sign-in service gives no way to read the address back, so only the
//! computer that added it shows it. On another computer of the account an
//! add is not refused, and the service then changes the address.

use iam_account::Email;
use identity::SignInKey;
use isonomic_proto::account as wire;
use isonomic_proto::{ErrorCode, WireError};

use super::{address, code_of, error, name, refused, start_again, under_way, Emails, Purpose};
use crate::keeper::Keeper;
use crate::record;

/// What the person reads adding an email to the built-in wallet made with
/// the recovery kit alone.
pub(crate) const BUILT_IN_NOT_YET: &str =
    "Adding an email to Isonomic's built-in wallet isn't supported yet. Your recovery kit is \
     its way back.";
/// What the person reads adding an email to an account that has one.
const HAS_ONE: &str = "Your account has an email already. Change it instead.";

impl Emails {
    /// The account this computer is signed in to, if a wallet owns it and
    /// it has no email yet; otherwise why not.
    fn may_add(&self) -> Result<record::Record, WireError> {
        let (account, kept) = self.wallet_account(|keeper| match keeper {
            // The built-in wallet's key log binds no wallet to add it to.
            Keeper::ThisComputer => refused(BUILT_IN_NOT_YET),
            _ => refused(HAS_ONE),
        })?;
        if account.email.is_some() {
            return Err(refused(HAS_ONE));
        }
        Ok(kept)
    }

    /// Send a code to `email`, to add it to the account.
    pub(crate) fn add_begin(&self, email: &str) -> Result<wire::Challenge, WireError> {
        self.may_add()?;
        let email = address(email)?;
        let mut slot = self.pending();
        let challenge = self.send(&email, SignInKey::Account)?;
        Ok(under_way(&mut slot, challenge, email, Purpose::Add))
    }

    /// Check `code` and add the address to the account. Once the code is
    /// right the challenge is spent, whether the address is added or not.
    pub(crate) fn add_finish(&self, challenge: &str, code: &str) -> Result<(), WireError> {
        let _turn = self.accounts.chain.turn();
        let kept = self.may_add()?;
        let code = code_of(code)?;
        let mut slot = self.pending();
        slot.as_ref()
            .filter(|p| matches!(p.purpose, Purpose::Add) && name(&p.challenge) == challenge)
            .ok_or_else(start_again)?;
        let mut service = (self.connect)();
        self.register(&mut slot, &mut *service, &code, &kept.id, "added to")
    }

    /// Keep `email` here as the address the service now has for the
    /// account of `id`, or that it has none. `done` says what the service
    /// did, for the person, if it can't be kept.
    pub(super) fn keep_address(
        &self,
        id: &str,
        email: Option<&Email>,
        done: &str,
    ) -> Result<(), WireError> {
        let root = &self.accounts.root;
        let kept = match email {
            Some(email) => record::keep_added_email(root, id, email.as_str()),
            None => record::forget_added_email(root, id),
        };
        kept.map_err(|why| {
            error(
                ErrorCode::IdentityUnavailable,
                format!(
                    "Your email was {done} your account, but Isonomic couldn't save that in its \
                     data folder ({why}), so this computer doesn't show it."
                ),
            )
        })
    }
}
