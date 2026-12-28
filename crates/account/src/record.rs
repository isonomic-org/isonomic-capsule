// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The account this computer is signed in to, kept in the Capsule as
//! `identity/account.json`. It holds no secret.
//!
//! The proof is the key log, not this file: the file only says how the
//! person signed in, and counts only while the log of the ID it names binds
//! the wallet it names, or, for an email
//! code, its sign-in service's key. A recovery kit's restore sets it aside with the
//! rest of the ID's records.
//!
//! For a wallet's account on a chain, in test builds, what counts is that the
//! chain had this computer in it (`chain`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::page::Way;
use crate::Accounts;

/// The version this build writes and reads.
pub(crate) const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub version: u32,
    /// The Isonomic ID the wallet is linked to.
    pub id: String,
    /// The account's address: the wallet's, or, for an email code, the
    /// Isonomic ID.
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallet: Option<String>,
    pub way: Way,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The account is on a chain, and `account/wallet.json` says so too: the
    /// ID's key log binds no wallet for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_chain: bool,
    /// When the person signed in on this computer, in Unix seconds.
    pub signed_in: u64,
}

fn file(root: &Path) -> PathBuf {
    root.join("identity").join("account.json")
}

/// The record in the Capsule at `root`, if there is one.
pub(crate) fn read(root: &Path) -> Result<Option<Record>, String> {
    let text = match std::fs::read_to_string(file(root)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    // Where it breaks, never what it holds: it has the email address.
    let record: Record = serde_json::from_str(&text)
        .map_err(|e| format!("not a record, at line {} column {}", e.line(), e.column()))?;
    if record.version != VERSION {
        return Err(format!("version {} is not known", record.version));
    }
    Ok(Some(record))
}

/// Forget the record: the person signed out.
pub(crate) fn forget(root: &Path) -> Result<(), String> {
    match std::fs::remove_file(file(root)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    // Gone after a power cut too. It is gone now either way, so a failure
    // here doesn't undo the sign-out.
    if let Err(e) = capsule_core::durable::sync_folder(&root.join("identity")) {
        capsule_core::log::line(&format!("account: a sign-out was not synced ({e})"));
    }
    Ok(())
}

/// Keep `record`, written whole.
pub(crate) fn write(root: &Path, record: &Record) -> Result<(), String> {
    let text = serde_json::to_string_pretty(record).map_err(|e| e.to_string())?;
    capsule_core::durable::write(&file(root), text.as_bytes()).map_err(|e| e.to_string())
}

/// The address a wallet account added here (`email::add`), kept apart
/// from the record as `identity/added-email.json`: the sign-in service
/// gives no way to read it back, and the record is written anew at each
/// sign-in. It stays through a sign-out, since the account keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Added {
    version: u32,
    /// The Isonomic ID of the account it was added to.
    id: String,
    email: String,
}

fn added_file(root: &Path) -> PathBuf {
    root.join("identity").join("added-email.json")
}

/// The address added to the account of `id` on this computer, if any. A
/// file that can't be read says nothing.
pub(crate) fn added_email(root: &Path, id: &str) -> Option<String> {
    let text = std::fs::read_to_string(added_file(root)).ok()?;
    let added: Added = serde_json::from_str(&text).ok()?;
    (added.version == VERSION && added.id == id).then_some(added.email)
}

/// Keep `email` as added to the account of `id`, written whole.
pub(crate) fn keep_added_email(root: &Path, id: &str, email: &str) -> Result<(), String> {
    let added = Added {
        version: VERSION,
        id: id.to_string(),
        email: email.to_string(),
    };
    let text = serde_json::to_string_pretty(&added).map_err(|e| e.to_string())?;
    capsule_core::durable::write(&added_file(root), text.as_bytes()).map_err(|e| e.to_string())
}

/// Forget the address added to the account of `id`: it was removed. One
/// added to another account stays.
pub(crate) fn forget_added_email(root: &Path, id: &str) -> Result<(), String> {
    if added_email(root, id).is_none() {
        return Ok(());
    }
    match std::fs::remove_file(added_file(root)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    capsule_core::durable::sync_folder(&root.join("identity")).map_err(|e| e.to_string())
}

/// Why a record was not kept.
pub(crate) enum NotKept {
    /// It could not be written.
    Unsaved(String),
    /// It was written, and doesn't read back as the account signed in to:
    /// why, if reading failed.
    Unread(Option<String>),
}

impl Accounts {
    /// Keep `kept` as the account signed in to: said to have worked once it
    /// reads back. If it doesn't, an account just joined beside the own ID
    /// is let go again, so that none stays joined that no record names.
    pub(crate) fn keep_record(&self, kept: &Record) -> Result<(), NotKept> {
        let done = match write(&self.root, kept) {
            Err(e) => Err(NotKept::Unsaved(e)),
            Ok(()) => match self.account() {
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err(NotKept::Unread(None)),
                Err(e) => Err(NotKept::Unread(Some(e.to_string()))),
            },
        };
        if done.is_err() {
            self.leave_beside();
        }
        done
    }

    /// At the start: with no record, nobody is signed in, and an account
    /// joined beside the own ID is let go. An engine stopped after the
    /// identity kept the account and before this record was.
    pub(crate) fn leave_unrecorded(&self) {
        if !matches!(read(&self.root), Ok(Some(_))) {
            self.leave_beside();
        }
    }

    fn leave_beside(&self) {
        if let Err(e) = self.identity.leave_beside() {
            capsule_core::log::line(&format!(
                "account: an account joined beside this computer's own ID with no record of \
                 it was not let go ({e})"
            ));
        }
    }
}
