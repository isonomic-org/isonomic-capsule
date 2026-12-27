// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An email code brings a computer already in use into an account beside
//! its own ID (`beside`). The code was asked for with the key made for the
//! account ([`super::SignInKey::Beside`]), so the sign-in service lets that
//! key in, and nothing of the own ID is sent or changed. On such a
//! computer every sign-in's first code is asked for with that key.

use iam_account::Email;
use iam_email_login::{Challenge, Held, Service};
use id_core::{PrincipalId, Signer};

use super::beside::{may_stand_beside, Joining, Side, SignInKey};
use super::{EmailError, Person};

impl Person {
    /// Join the account `held`, which `email` signs in to, beside this
    /// computer's own ID. `challenge` was asked for with the key made for
    /// it. Gives the account's ID; the person's own ID stays as it is.
    pub(super) fn email_join_beside(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
        email: &Email,
        held: &Held,
    ) -> Result<PrincipalId, EmailError> {
        self.get()?;
        let side = Side::Beside(self.join_set());
        let device = self.join_device(side)?;
        let _kit = self.kit_lock();
        let own = self.own_log()?;
        if held.log.id() == own.id() {
            return Err(EmailError::SameId);
        }
        self.in_no_account()?;
        let joining = |managed| Joining::Email { email, managed };
        if !held.log.state().keys.contains_key(&device.public_key()) {
            may_stand_beside(&own, &held.log, &joining(held.managed))?;
        }
        let (log, managed) = self.let_in(service, challenge, held, (side, &device))?;
        self.keep_beside(side, &own, &log, &joining(managed), &device.public_key())?;
        Ok(log.id().clone())
    }

    /// The key a sign-in's first code is asked for with: on a computer in
    /// use whose own ID is in no email account (nor may be, an answer
    /// having been lost), the one made for an account beside it, so the
    /// own ID's key never asks for an address it may not become the
    /// account of; else the own ID's.
    pub(crate) fn email_sign_in_key(&self) -> Result<SignInKey, EmailError> {
        let own = self.read()?;
        let claimed = match &own {
            Some(own) => self.email_claimed(own)?,
            None => false,
        };
        match !claimed && self.in_use()? {
            true => Ok(SignInKey::Beside),
            false => Ok(SignInKey::Own),
        }
    }
}
