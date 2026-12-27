// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet account adds an email address, so that a new computer finds
//! the account with a code. The sign-in service keeps no key for it: the
//! code finds the account, and its wallet still lets each computer in. The
//! key log is not changed here, so nothing is written.

use iam_account::Reach;
use iam_email_login::{Challenge, Client, LoginError, Service};

use super::{EmailError, IdentityError, Person};

impl Person {
    /// Register the address `challenge` was verified for with the account
    /// of this computer's ID, which a wallet owns. The address has no
    /// account of its own (the code's answer said so).
    pub fn email_add(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
    ) -> Result<(), EmailError> {
        let (_, device) = self.signer()?;
        let _kit = self.kit_lock();
        self.finish_stopped()?;
        let log = self
            .read()?
            .ok_or_else(|| IdentityError::Unreadable("it is gone".into()))?;
        let client = Client::new(&device, Reach::default());
        client
            .add_email(service, challenge, &log, self.now())
            .map_err(|e| match e {
                LoginError::NotOwnedByWallet => EmailError::NoWallet,
                e => e.into(),
            })
    }
}
