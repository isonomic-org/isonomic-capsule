// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The account's Vault as a [`Store`]: the six calls of a destination, and
//! the list, the snapshots and the files beside them a save and a restore ask
//! for.
//!
//! A Capsule is named at Vault by the digest of its name, and labelled with
//! its name sealed to the owner wallet's root. Each head row carries the
//! engine's head as JSON. Vault checks only a row's position, so a head is
//! written after the one the caller took to be the newest, or not at all
//! ([`Refused::Conflict`]).
//!
//! Beside the snapshots Vault keeps one file: a list of wraps, which it
//! takes only as the identity library writes one, signed by a computer of
//! the account's key log and sealed to computers of it alone. So it keeps
//! the list of one Capsule, the one that saves there, and that Capsule's
//! name is the one a list names. Computers' cards are not kept there: a
//! computer seals to its own key, the computers the list already opens
//! for, and the wallet's root.

use archive::{Found, Freshness, Head, PackId, Refused};
use cloud_vault::wire::{Code, HeadRow};
use cloud_vault::{capsule_id, Account, Error, Heads};
use id_backup::wraps::Wraps;

use crate::openers::{card, list};
use crate::{Store, Unopened};

pub(crate) struct VaultStore {
    account: Account,
}

impl VaultStore {
    pub(crate) fn new(account: Account) -> Self {
        Self { account }
    }

    /// The heads of `capsule`, the backup the account's list there is
    /// for. Vault keeps one list per account, so another backup is
    /// refused before anything of it is sent.
    fn heads(&self, capsule: &str) -> Result<Option<Heads>, Refused> {
        if named(&self.account.wraps()).is_some_and(|list| list.backup != capsule) {
            return Err(another());
        }
        self.account.heads(&capsule_id(capsule)).map_err(refused)
    }
}

fn another() -> Refused {
    Refused::Other("Cloud Vault keeps another Capsule's backups for your account".into())
}

/// Why an account couldn't be opened, for the window.
pub(crate) fn unopened(e: Error) -> Unopened {
    match e {
        Error::Unreachable(why) => Unopened::Unreachable(why),
        Error::NeedsRoot => Unopened::NeedsWallet,
        Error::Refused(f)
            if matches!(
                f.code,
                Code::Busy | Code::RateLimited | Code::Unavailable | Code::Contended
            ) =>
        {
            Unopened::Unreachable(f.to_string())
        }
        Error::Refused(f) => Unopened::Refused(format!("Cloud Vault refused this computer: {f}.")),
        other => Unopened::Refused(format!("Cloud Vault can't be used now: {other}.")),
    }
}

fn refused(e: Error) -> Refused {
    match e.code() {
        Some(Code::HeadConflict) => Refused::Conflict,
        Some(Code::PackMissing) => Refused::Missing,
        // Another list got there first: the caller reads it and writes the
        // next.
        Some(Code::Contended) => Refused::Conflict,
        _ if e == Error::ReadOnly => Refused::Other(
            "This computer isn't in your account at Cloud Vault yet, so it can restore from it but \
             not save there"
                .into(),
        ),
        _ => Refused::Other(match e {
            Error::Refused(_) => e.to_string(),
            _ => format!("Cloud Vault: {e}"),
        }),
    }
}

/// The engine's head a row carries, when it names the row's list.
fn engine_head(row: &HeadRow) -> Result<Head, Refused> {
    let head: Head = serde_json::from_slice(&row.head)
        .map_err(|_| Refused::Other("Cloud Vault holds a head this version can't read".into()))?;
    if head.root.0 != row.root {
        return Err(Refused::Other(
            "Cloud Vault holds a head that names two lists".into(),
        ));
    }
    Ok(head)
}

/// The engine's head at the position to restore.
fn live(heads: &Heads) -> Result<Head, Refused> {
    let row = heads
        .live_row()
        .ok_or_else(|| Refused::Other("Cloud Vault lost its newest head".into()))?;
    engine_head(row)
}

impl archive::Destination for VaultStore {
    fn has(&self, ids: &[PackId]) -> Result<Vec<bool>, Refused> {
        let ids: Vec<[u8; 32]> = ids.iter().map(|id| id.0).collect();
        self.account.has(&ids).map_err(refused)
    }

    fn put_pack(&self, id: PackId, bytes: &[u8]) -> Result<(), Refused> {
        self.account.put_pack(id.0, bytes).map_err(refused)
    }

    fn get_pack(&self, id: PackId) -> Result<Vec<u8>, Refused> {
        self.account.get_pack(id.0).map_err(refused)
    }

    fn head(&self, capsule: &str) -> Result<Option<Found>, Refused> {
        let Some(heads) = self.heads(capsule)? else {
            return Ok(None);
        };
        Ok(Some(Found {
            head: live(&heads)?,
            // Vault's statements aren't checked here yet.
            freshness: Freshness::NotProved,
        }))
    }

    fn put_head(&self, capsule: &str, after: Option<&Head>, next: &Head) -> Result<(), Refused> {
        let heads = self.heads(capsule)?;
        let now = heads.as_ref().map(live).transpose()?;
        if now.as_ref() != after {
            return Err(Refused::Conflict);
        }
        let json = serde_json::to_vec(next).map_err(|e| Refused::Other(e.to_string()))?;
        let newest = heads.map(|h| h.newest);
        self.account
            .put_head(&capsule_id(capsule), newest, json, next.root.0, capsule)
            .map_err(refused)
    }

    fn head_numbered(&self, capsule: &str, number: u64) -> Result<Option<Head>, Refused> {
        let Some(heads) = self.heads(capsule)? else {
            return Ok(None);
        };
        // After an undo a number can come twice: the newest row is it.
        for (_, row) in heads.rows.iter().rev() {
            let head = engine_head(row)?;
            if head.number == number {
                return Ok(Some(head));
            }
        }
        Ok(None)
    }
}

/// The list in the wraps blob `blob`, as it names itself, before any check
/// of who wrote it: its Capsule's name and generation.
fn named(blob: &[u8]) -> Option<Wraps> {
    let signed = cloud_vault::log::canonical(blob)?;
    id_core::from_cbor(signed.payload()).ok()
}

impl Store for VaultStore {
    fn backups(&self) -> Result<Vec<String>, Refused> {
        let capsules = self.account.capsules().map_err(refused)?;
        let Some(name) = named(&self.account.wraps()).map(|list| list.backup) else {
            return Ok(Vec::new());
        };
        let saved = capsules
            .iter()
            .any(|c| !c.deleted && c.id == capsule_id(&name));
        Ok(saved.then_some(name).into_iter().collect())
    }

    fn snapshots(&self, capsule: &str) -> Result<Vec<Head>, Refused> {
        let Some(heads) = self.heads(capsule)? else {
            return Ok(Vec::new());
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for (_, row) in heads.rows.iter().rev() {
            let head = engine_head(row)?;
            if seen.insert(head.number) {
                out.push(head);
            }
        }
        Ok(out)
    }

    fn side(&self, shelf: &str, name: &str) -> Result<Option<Vec<u8>>, Refused> {
        match shelf {
            list::SHELF => {
                let blob = self.account.wraps();
                let of_this = named(&blob).is_some_and(|list| list.backup == name);
                Ok(of_this.then_some(blob))
            }
            card::SHELF => Ok(None),
            _ => Err(Refused::Other(format!("Cloud Vault keeps no {shelf}"))),
        }
    }

    fn put_side(&self, shelf: &str, name: &str, bytes: &[u8]) -> Result<(), Refused> {
        match shelf {
            list::SHELF => {
                let there = named(&self.account.wraps());
                if there.is_some_and(|list| list.backup != name) {
                    return Err(another());
                }
                self.account.put_wraps(bytes.to_vec()).map_err(refused)
            }
            // Not kept there: a list seals to the computers it opens for
            // already.
            card::SHELF => Ok(()),
            _ => Err(Refused::Other(format!("Cloud Vault keeps no {shelf}"))),
        }
    }
}
