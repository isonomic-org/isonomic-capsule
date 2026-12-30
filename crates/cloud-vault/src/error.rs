// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Why a call to Vault didn't do as asked.

use crate::codec::Malformed;
use crate::wire::Failure;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Vault answered, and refused.
    Refused(Failure),
    /// Nothing usable came back, in plain words.
    Unreachable(String),
    /// Vault's key log doesn't hold this computer, so it doesn't write
    /// there.
    ReadOnly,
    /// Only the owner wallet's root finds the account's record now: no
    /// finder kept here names it, and the wallet's name is taken by it.
    NeedsRoot,
    /// Vault's answer doesn't hold together, in plain words.
    Damaged(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(failure) => write!(f, "Cloud Vault refused: {failure}"),
            Self::Unreachable(why) | Self::Damaged(why) => f.write_str(why),
            Self::ReadOnly => {
                f.write_str("this computer can read the account's backups but not save there yet")
            }
            Self::NeedsRoot => f.write_str("only the phone wallet that owns the account finds it"),
        }
    }
}

impl std::error::Error for Error {}

impl From<Failure> for Error {
    fn from(f: Failure) -> Self {
        Self::Refused(f)
    }
}

impl From<Malformed> for Error {
    fn from(e: Malformed) -> Self {
        Self::Damaged(e.to_string())
    }
}

impl Error {
    /// The failure code, when Vault refused.
    pub fn code(&self) -> Option<crate::wire::Code> {
        match self {
            Self::Refused(f) => Some(f.code),
            _ => None,
        }
    }
}
