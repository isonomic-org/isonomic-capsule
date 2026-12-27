// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `email-login.json` says which managed key is the sign-in service's,
//! since the key log cannot: in `identity/` for this computer's own ID, in
//! `identity/joined/` for an account joined beside it (`beside`), with the
//! address there. It counts only while that side's log commits the key.

use iam_account::managed::has_managed;
use id_core::log::{Commitment, Log};
use id_core::{Digest, PrincipalId};
use serde::{Deserialize, Serialize};

use super::beside::Side;
use super::{IdentityError, Person};

/// The version of `email-login.json` this build writes and reads.
const VERSION: u32 = 1;

/// `email-login.json`, in `identity/` or, for an account joined beside
/// the own ID, in `identity/joined/`.
#[derive(Serialize, Deserialize)]
pub(super) struct Kept {
    version: u32,
    id: String,
    /// The managed key's fingerprint, in hexadecimal.
    pub(super) managed: String,
    /// The address, for an account joined beside the own ID only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
}

impl Kept {
    pub(super) fn digest(&self) -> Option<Digest> {
        let bytes = crate::files::unhex(&self.managed)?;
        Some(Digest::from_bytes(<[u8; 32]>::try_from(bytes).ok()?))
    }

    pub(super) fn address(&self) -> Option<iam_account::Email> {
        iam_account::Email::parse(self.email.as_deref()?).ok()
    }
}

impl Person {
    pub(super) fn email_file(&self, side: Side) -> std::path::PathBuf {
        self.side_dir(side).join("email-login.json")
    }

    /// The account's ID, if its log commits the sign-in service's key: the
    /// account is an email account. The own ID's, or the one joined beside
    /// it. Reads files only.
    pub fn email_login(&self) -> Result<Option<PrincipalId>, IdentityError> {
        self.email_login_of(self.account_side()?)
    }

    /// `side`'s ID, if it is an email account.
    pub(super) fn email_login_of(&self, side: Side) -> Result<Option<PrincipalId>, IdentityError> {
        let Some(kept) = self.kept_managed_of(side)? else {
            return Ok(None);
        };
        Ok(self.read_side(side)?.and_then(|log| {
            let committed =
                |c: &Commitment| has_managed(log.state(), &c.key) && c.key.to_hex() == kept.managed;
            let ours = log.id().as_str() == kept.id && log.state().next.iter().any(committed);
            ours.then(|| log.id().clone())
        }))
    }

    /// The own ID's `email-login.json`, whether or not the log commits its
    /// key.
    pub(super) fn kept_managed(&self) -> Result<Option<Kept>, IdentityError> {
        self.kept_managed_of(Side::Own)
    }

    /// `side`'s `email-login.json`.
    pub(super) fn kept_managed_of(&self, side: Side) -> Result<Option<Kept>, IdentityError> {
        let text = match std::fs::read_to_string(self.email_file(side)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(IdentityError::Unreadable(e.to_string())),
        };
        // A damaged file says nothing; signing in again writes it anew.
        let kept = serde_json::from_str::<Kept>(&text).ok();
        Ok(kept.filter(|k| k.version == VERSION))
    }

    /// Whether the ID of `log` is an email account, or may be one: the
    /// service was asked to take it, and its answer never came.
    pub(super) fn email_claimed(&self, log: &Log) -> Result<bool, IdentityError> {
        let kept = self.kept_managed()?;
        Ok(kept.is_some_and(|k| k.id == log.id().as_str()))
    }

    pub(super) fn keep_managed(&self, log: &Log, managed: &Digest) -> Result<(), IdentityError> {
        self.keep_managed_of(Side::Own, log, managed, None)
    }

    /// Keep `side`'s `email-login.json`, with `email` beside the own ID.
    pub(super) fn keep_managed_of(
        &self,
        side: Side,
        log: &Log,
        managed: &Digest,
        email: Option<&iam_account::Email>,
    ) -> Result<(), IdentityError> {
        let kept = Kept {
            version: VERSION,
            id: log.id().as_str().to_string(),
            managed: managed.to_hex(),
            email: email.map(|e| e.as_str().to_string()),
        };
        let text = serde_json::to_string_pretty(&kept).expect("plain fields serialize");
        crate::files::write_whole(&self.email_file(side), text.as_bytes())
            .map_err(|e| IdentityError::Save(e.to_string()))
    }
}
