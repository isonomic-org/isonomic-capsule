// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `chain` in an ordinary build: no wallet's account on a chain is kept,
//! read or signed in to.

use std::path::Path;
use std::sync::Arc;

use crate::{AccountError, Accounts, Started};

pub(crate) struct Side;

pub(crate) struct Turn;

impl Side {
    pub(crate) fn off() -> Self {
        Self
    }

    pub(crate) fn turn(&self) -> Turn {
        Turn
    }

    pub(crate) fn is_on(&self) -> bool {
        false
    }
}

pub(crate) fn signed_in(_: &Path) -> Option<identity::WalletAddress> {
    None
}

pub(crate) fn claimed(_: &Path) -> Result<bool, String> {
    Ok(false)
}

impl Accounts {
    pub(crate) async fn begin_on_chain(self: &Arc<Self>) -> Result<Started, AccountError> {
        Err(AccountError::NoPage)
    }

    pub(crate) fn chain_computers(&self) -> Option<Vec<(String, u64, bool)>> {
        None
    }
}
