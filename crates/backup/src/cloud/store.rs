// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The account's Vault as a [`Store`]: the six calls of a destination, and
//! the list, the snapshots and the files beside them a save and a restore ask
//! for.
//!
//! A Capsule is named at Vault by the digest of its name, and labelled with
//! its name sealed. Each head row carries the engine's head as JSON. Vault
//! checks only a row's position, so a head is written after the one
//! the caller took to be the newest, or not at all ([`Refused::Conflict`]).

use archive::{Found, Freshness, Head, PackId, Refused};
use cloud_vault::wire::{Code, HeadRow};
use cloud_vault::{capsule_id, Account, Error, Heads};

use super::sides;
use crate::{Store, Unopened};

pub(crate) struct VaultStore {
    account: Account,
}

impl VaultStore {
    pub(crate) fn new(account: Account) -> Self {
        Self { account }
    }

    fn heads(&self, capsule: &str) -> Result<Option<Heads>, Refused> {
        self.account.heads(&capsule_id(capsule)).map_err(refused)
    }
}

/// Why an account couldn't be opened, for the window.
pub(crate) fn unopened(e: Error) -> Unopened {
    match e {
        Error::Unreachable(why) => Unopened::Unreachable(why),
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
        _ if e == Error::ReadOnly => Refused::Other(
            "This computer can restore from Cloud Vault, but saving there from a second computer \
             isn't built yet. Save to a folder for now"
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

impl Store for VaultStore {
    fn backups(&self) -> Result<Vec<String>, Refused> {
        let capsules = self.account.capsules().map_err(refused)?;
        let mut names: Vec<String> = capsules
            .into_iter()
            .filter(|c| !c.deleted)
            .filter_map(|c| c.name.filter(|name| capsule_id(name) == c.id))
            .collect();
        names.sort();
        Ok(names)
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
        let sides = sides::read(&self.account.wraps()).map_err(Refused::Other)?;
        Ok(sides.get(&sides::name(shelf, name)).cloned())
    }

    fn put_side(&self, shelf: &str, name: &str, bytes: &[u8]) -> Result<(), Refused> {
        self.account.refresh().map_err(refused)?;
        let mut sides = sides::read(&self.account.wraps()).map_err(Refused::Other)?;
        sides.insert(sides::name(shelf, name), bytes.to_vec());
        let blob = sides::write(&sides).map_err(Refused::Other)?;
        self.account.put_wraps(blob).map_err(refused)
    }
}
