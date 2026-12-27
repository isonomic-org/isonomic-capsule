// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An email code brings a computer already in use into an account beside
//! its own ID (`beside`). The code was asked for with the key made for the
//! account ([`super::SignInKey::Beside`]), so the sign-in service lets that
//! key in, and nothing of the own ID is sent or changed.

use iam_account::{Email, Reach};
use iam_email_login::{Challenge, Client, Held, Service};
use id_core::{PrincipalId, Signer};

use super::beside::{may_stand_beside, Joining, Side};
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
        let (set, device) = self.beside_key("device-signing")?;
        let _kit = self.kit_lock();
        let own = self.own_log()?;
        if held.log.id() == own.id() {
            return Err(EmailError::SameId);
        }
        self.in_no_account()?;
        let joining = |managed| Joining::Email { email, managed };
        let inside = held.log.state().keys.contains_key(&device.public_key());
        let (log, managed) = if inside {
            // Let in before, and the answer was lost or not kept.
            (held.log.clone(), held.managed)
        } else {
            may_stand_beside(&own, &held.log, &joining(held.managed))?;
            let (_, rotation) = self.beside_key("device-rotation")?;
            let first = rotation.public_key().fingerprint();
            let client = Client::new(&device, Reach::default());
            let joined = client.join(service, challenge, held, first, None, self.now())?;
            (joined.log, joined.managed)
        };
        let side = Side::Beside(set);
        self.keep_beside(side, &own, &log, &joining(managed), &device.public_key())?;
        Ok(log.id().clone())
    }
}
