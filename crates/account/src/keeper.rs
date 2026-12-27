// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who keeps an account's key log beside this computer: where its other
//! computers are read from, and whether the sign-in service holds a key
//! for it (`managed`). One place says it, so a kind of account is never
//! taken for another.

use crate::Account;

/// Who keeps the key log of the account this computer is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keeper {
    /// A wallet's: the keeper of wallet logs, or a chain. An email added
    /// to it only finds the account.
    Wallet,
    /// The email sign-in service, which holds a key for the account: an
    /// email account, or the built-in wallet made with an email.
    Service,
    /// This computer alone: the built-in wallet whose way back is the
    /// recovery kit.
    ThisComputer,
}

impl Account {
    pub(crate) fn keeper(&self) -> Keeper {
        match (&self.wallet, &self.email) {
            (Some(_), _) => Keeper::Wallet,
            (None, Some(_)) => Keeper::Service,
            (None, None) => Keeper::ThisComputer,
        }
    }
}
