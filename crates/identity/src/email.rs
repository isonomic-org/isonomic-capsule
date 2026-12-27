// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with an email code, for the engine's account service. What
//! changes in the key log is [`crate::Person`]'s.

use iam_account::{Email, Reach};
use iam_email_login::{Challenge, Client, Code, Held, NewComputer, Service, Verified};

use crate::{EmailError, IdentityError, IdentityService, SignInKey};

/// Every call may block on the key store and on `service`.
impl IdentityService {
    /// The account's ID, if it is an email account: the person's own, or
    /// one joined beside it. Reads files only.
    pub fn email_login(&self) -> Result<Option<String>, IdentityError> {
        let found = self.0.person.email_login()?;
        Ok(found.map(|id| id.as_str().to_string()))
    }

    /// When the account's ID was made, in Unix seconds, if there is one.
    pub fn made_at(&self) -> Result<Option<u64>, IdentityError> {
        self.0.person.made_at()
    }

    /// The key a sign-in's first code is asked for with: on a computer in
    /// use, one made for an account beside its own ID, so the sign-in
    /// service never sees the own ID's key ask for an address it does not
    /// become the account of.
    pub fn email_sign_in_key(&self) -> Result<SignInKey, EmailError> {
        self.person_id()?;
        self.0.person.email_sign_in_key()
    }

    /// Ask for a code to be sent to `email`, with `key`.
    pub fn email_begin(
        &self,
        service: &mut dyn Service,
        email: &Email,
        key: SignInKey,
    ) -> Result<Challenge, EmailError> {
        self.person_id()?;
        let device = self.0.person.email_signer(key, true)?;
        let client = Client::new(&device, Reach::default());
        Ok(client.begin(service, email, self.0.person.now())?)
    }

    /// Check the code the person typed, for a code asked for with `key`.
    pub fn email_verify(
        &self,
        service: &mut dyn Service,
        (challenge, key): (&Challenge, SignInKey),
        code: &Code,
    ) -> Result<Verified, EmailError> {
        let device = self.0.person.email_signer(key, false)?;
        let client = Client::new(&device, Reach::default());
        Ok(client.verify(service, challenge, code, self.0.person.now())?)
    }

    /// The address is new: make the person's ID its account, by a code
    /// asked for with `key`. Gives the ID. [`EmailError::OwnCode`] says
    /// one more code is needed, asked for with [`SignInKey::Own`].
    pub fn email_create(
        &self,
        service: &mut dyn Service,
        asked: (&Challenge, SignInKey),
    ) -> Result<String, EmailError> {
        let id = self.0.person.email_create(service, asked)?;
        Ok(id.as_str().to_string())
    }

    /// The address `email` signs in to `held`: put this computer in that
    /// account, with the key the code was asked for with. Gives the
    /// account's ID. [`EmailError::NewCode`] says the account is to be
    /// joined beside the own ID, by a code asked for with
    /// [`SignInKey::Beside`].
    pub fn email_join(
        &self,
        service: &mut dyn Service,
        (challenge, email, key): (&Challenge, &Email, SignInKey),
        held: &Held,
    ) -> Result<String, EmailError> {
        let id = self
            .0
            .person
            .email_join(service, (challenge, email, key), held)?;
        self.0.joined();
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
