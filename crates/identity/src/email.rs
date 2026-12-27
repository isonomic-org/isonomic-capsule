// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with an email code, for the engine's account service. What
//! changes in the key log is [`crate::Person`]'s.

use iam_account::{Email, Reach};
use iam_email_login::{Challenge, Client, Code, Held, NewComputer, Service, Verified};

use crate::{EmailError, IdentityError, IdentityService};

/// Every call may block on the key store and on `service`.
impl IdentityService {
    /// The person's ID, if it is an email account. Reads files only.
    pub fn email_login(&self) -> Result<Option<String>, IdentityError> {
        let found = self.0.person.email_login()?;
        Ok(found.map(|id| id.as_str().to_string()))
    }

    /// When the person's ID was made, in Unix seconds, if there is one.
    pub fn made_at(&self) -> Result<Option<u64>, IdentityError> {
        self.0.person.made_at()
    }

    /// Ask for a code to be sent to `email`.
    pub fn email_begin(
        &self,
        service: &mut dyn Service,
        email: &Email,
    ) -> Result<Challenge, EmailError> {
        self.person_id()?;
        let (_, device) = self.0.person.signer()?;
        let client = Client::new(&device, Reach::default());
        Ok(client.begin(service, email, self.0.person.now())?)
    }

    /// Check the code the person typed.
    pub fn email_verify(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
        code: &Code,
    ) -> Result<Verified, EmailError> {
        let (_, device) = self.0.person.signer()?;
        let client = Client::new(&device, Reach::default());
        Ok(client.verify(service, challenge, code, self.0.person.now())?)
    }

    /// The address is new: make the person's ID its account. Gives the ID.
    pub fn email_create(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
    ) -> Result<String, EmailError> {
        let id = self.0.person.email_create(service, challenge)?;
        Ok(id.as_str().to_string())
    }

    /// The address signs in to `held`: put this computer in that account.
    /// Gives the account's ID, which is the person's from here on.
    pub fn email_join(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
        held: &Held,
    ) -> Result<String, EmailError> {
        let id = self.0.person.email_join(service, challenge, held)?;
        // What was read about apps and grants was the ID's set aside.
        self.0.forget();
        Ok(id.as_str().to_string())
    }

    /// Read the email account from `service`: keep a longer key log here,
    /// and give each computer that joined since the last look to `tell`,
    /// which says whether it was told. Gives how many were told.
    pub fn email_catch_up(
        &self,
        service: &mut dyn Service,
        tell: &mut dyn FnMut(&NewComputer) -> bool,
    ) -> Result<usize, EmailError> {
        self.0.person.email_catch_up(service, tell)
    }

    /// The address is new and the account is a wallet's: add it to the
    /// account, so a code to it finds the account from a new computer. An
    /// address the account had is changed for this one.
    pub fn email_add(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
    ) -> Result<(), EmailError> {
        self.0.person.email_add(service, challenge)
    }

    /// Check a code sent to the address a wallet account has: true when it
    /// is right and the address still finds this account.
    pub fn email_is_ours(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
        code: &Code,
    ) -> Result<bool, EmailError> {
        self.0.person.email_is_ours(service, challenge, code)
    }

    /// Remove `email` from the wallet account: a code to it finds the
    /// account no more. False when the service held no address for it.
    pub fn email_remove(
        &self,
        service: &mut dyn Service,
        email: &Email,
    ) -> Result<bool, EmailError> {
        self.0.person.email_remove(service, email)
    }
}
