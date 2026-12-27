// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet account's email address, so that a new computer finds the
//! account with a code: adding it (which changes one it had), checking a
//! code to the address it has, and removing it. The sign-in service keeps
//! no key for it: the code finds the account, and its wallet still lets
//! each computer in. The key log is not changed here, so nothing is
//! written.

use iam_account::{Email, Reach};
use iam_email_login::{Challenge, Client, Code, LoginError, Service, Verified};
use id_core::log::Log;

use super::{EmailError, Person};

impl Person {
    /// Run `ask` with the key that signs for the account this computer is
    /// in (the own ID's, or the one it joined beside it by) and the
    /// account's key log, newest here, under the kit's lock: the service is
    /// told of the log the computer has, and no restore runs beside it.
    fn with_wallet_log<T>(
        &self,
        ask: impl FnOnce(&Client<'_>, &Log, u64) -> Result<T, LoginError>,
    ) -> Result<T, EmailError> {
        self.get()?;
        let _kit = self.kit_lock();
        self.finish_stopped()?;
        let (side, log) = self.account_log()?;
        let device = self.side_device(side)?;
        let client = Client::new(&device, Reach::default());
        ask(&client, &log, self.now()).map_err(|e| match e {
            LoginError::NotOwnedByWallet => EmailError::NoWallet,
            e => e.into(),
        })
    }

    /// Register the address `challenge` was verified for with the account
    /// of this computer's ID, which a wallet owns. The address has no
    /// account of its own (the code's answer said so). An address the
    /// account had is changed for this one.
    pub fn email_add(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
    ) -> Result<(), EmailError> {
        self.with_wallet_log(|client, log, at| client.add_email(service, challenge, log, at))
    }

    /// Check `code`, sent for `challenge` to the address the account has:
    /// true when it is right and the address still finds this account,
    /// false when it is right but the address finds no account, or another.
    pub fn email_is_ours(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
        code: &Code,
    ) -> Result<bool, EmailError> {
        self.with_wallet_log(
            |client, log, at| match client.verify(service, challenge, code, at) {
                Ok(Verified::NoAccount | Verified::Account(_)) => Ok(false),
                Err(LoginError::WalletAccount(entries)) => {
                    let found = Log::open(entries, &crate::directory::checks());
                    Ok(found.is_ok_and(|found| found.id() == log.id()))
                }
                Err(e) => Err(e),
            },
        )
    }

    /// Remove `email`, the address the account has. True when this removed
    /// it, false when the service held none for the account (removed
    /// already, as when an answer was lost).
    pub fn email_remove(
        &self,
        service: &mut dyn Service,
        email: &Email,
    ) -> Result<bool, EmailError> {
        self.with_wallet_log(|client, log, at| client.remove_email(service, email, log, at))
    }
}
