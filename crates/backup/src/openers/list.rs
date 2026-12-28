// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A Capsule's list of wraps at a destination (`wraps/<capsule>`): read as
//! the account's key log says now, and written at each save.
//!
//! A save seals the backup key to this computer, every established
//! computer of the account, every computer one of them approved (it has a
//! wrap in the list already, or this computer approved it), and the
//! recorded root, each other computer only once its card is there to seal
//! to. A computer whose card is not there keeps the wrap it has, while the
//! key is the same: a destination that keeps no cards (the account's Cloud
//! Vault) still opens for every computer it opened for. A computer on
//! probation keeps the root and its wrap as they are (`Wraps::rewrite`), so
//! it can't add a way in.

use std::collections::BTreeSet;

use archive::{ArchiveKey, Refused};
use id_backup::hpke::Secret;
use id_backup::wraps::{self, Opener, RootRecord, Wrap, Wraps};
use id_core::{from_cbor, to_cbor, Signed};
use isonomic_proto::backup::{Opener as Shown, Openers, WalletOpener};
use isonomic_proto::{ErrorCode, WireError};
use zeroize::Zeroizing;

use super::card::{self, Sealable};
use super::{wallet, Member, Owner};
use crate::place::Store;

/// The shelf the lists are on.
pub(crate) const SHELF: &str = "wraps";

/// Where a list is read or written: the destination, the backup's name,
/// and this computer's place in the account.
pub(crate) struct At<'a> {
    pub store: &'a dyn Store,
    pub backup: &'a str,
    pub member: &'a Member,
}

fn failed(e: impl std::fmt::Display) -> WireError {
    WireError::new(ErrorCode::BackupFailed, e.to_string())
}

/// Why the destination refused; another list there first is a conflict,
/// which the writer meets by reading again ([`WRITE_TRIES`]).
fn refused(e: Refused) -> WireError {
    match e {
        Refused::Conflict => WireError::new(ErrorCode::BackupConflict, e.to_string()),
        e => failed(e),
    }
}

/// Times a list is read and written again when another got there first.
pub(crate) const WRITE_TRIES: usize = 3;

impl At<'_> {
    /// The list there, as the key log says now. One the account did not
    /// write, or that does not read, is as none: the log says why.
    pub(crate) fn read(&self) -> Result<Option<Wraps>, WireError> {
        let Some(bytes) = self.store.side(SHELF, self.backup).map_err(refused)? else {
            return Ok(None);
        };
        let established = |key: &id_core::PublicKey| self.member.established(key);
        let reader = wraps::Account {
            state: &self.member.state,
            established: &established,
        };
        let read = from_cbor::<Signed>(&bytes)
            .map_err(|_| wraps::WrapsError::Malformed)
            .and_then(|signed| reader.read(&signed, self.backup));
        match read {
            Ok(list) => Ok(Some(list)),
            Err(why) => {
                capsule_core::log::line(&format!(
                    "backup: the list of who opens backup {} is not used ({why})",
                    self.backup
                ));
                Ok(None)
            }
        }
    }

    /// The generation of a list there that is not used (its writer left the
    /// account, say), so the next one still follows it: 0 for none.
    fn generation_left(&self) -> u64 {
        let bytes = self.store.side(SHELF, self.backup).ok().flatten();
        bytes
            .and_then(|bytes| from_cbor::<Signed>(&bytes).ok())
            .and_then(|signed| from_cbor::<Wraps>(signed.payload()).ok())
            .map_or(0, |list| list.generation)
    }

    /// Put this computer's card there, if it is not the one there now.
    pub(crate) fn publish(&self, own: &Secret) -> Result<(), WireError> {
        let this = self.member.this_key();
        let name = card::name(&this);
        let there = self.store.side(card::SHELF, &name).map_err(refused)?;
        let mine = there
            .as_deref()
            .and_then(|bytes| card::read(bytes, &this))
            .is_some_and(|enc| enc[1..] == id_backup::hpke::Agreement::public_key(own)[..]);
        if mine {
            return Ok(());
        }
        let bytes = card::write(own, &*self.member.this).map_err(failed)?;
        self.store
            .put_side(card::SHELF, &name, &bytes)
            .map_err(refused)
    }

    /// The card there of the computer `key`, if it signed one.
    fn sealable(&self, key: &id_core::PublicKey) -> Result<Option<Sealable>, WireError> {
        let there = self
            .store
            .side(card::SHELF, &card::name(key))
            .map_err(refused)?;
        Ok(there
            .as_deref()
            .and_then(|bytes| card::read(bytes, key))
            .map(|encryption| Sealable {
                key: key.clone(),
                encryption,
            }))
    }

    /// Write the list there for `key`, after `current`, and give it.
    /// `approved` are the computers this one let in; `root` a root it just
    /// recorded; `own` this computer's opening key.
    pub(crate) fn write(
        &self,
        key: &ArchiveKey,
        current: Option<&Wraps>,
        (approved, root): (&BTreeSet<String>, Option<RootRecord>),
        own: &Secret,
    ) -> Result<Wraps, WireError> {
        let this = self.member.this_key();
        let epoch = u64::from(key.epoch());
        let wrap_of = |fingerprint| {
            current.and_then(|list| {
                list.to
                    .iter()
                    .find(|wrap| wrap.to == Opener::Computer(fingerprint))
            })
        };
        let (mut to, mut kept) = (Vec::new(), Vec::new());
        for computer in &self.member.computers {
            let fingerprint = computer.key.fingerprint();
            let opens = computer.key == this
                || self.member.established(&computer.key)
                || approved.contains(&fingerprint.to_hex())
                || wrap_of(fingerprint).is_some();
            if !opens {
                continue;
            }
            let sealable = match computer.key == this {
                true => Some(Sealable {
                    key: this.clone(),
                    encryption: card::encryption(own),
                }),
                false => self.sealable(&computer.key)?,
            };
            match (sealable, wrap_of(fingerprint)) {
                (Some(sealable), _) => to.push(sealable),
                // No card to seal to: its wrap, while it opens this key.
                (None, Some(wrap)) if current.is_some_and(|list| list.key == epoch) => {
                    kept.push(wrap.clone());
                }
                (None, _) => {}
            }
        }
        let to: Vec<_> = to.iter().map(Sealable::to).collect();
        let by = &*self.member.this;
        let signed = match current {
            // On probation, the root and its wrap stay as they are, and a
            // list a wallet opens keeps its key.
            Some(list) if !self.member.established(&this) && list.key == epoch => {
                list.rewrite(key.expose(), &to, by)
            }
            Some(list) if !self.member.established(&this) && list.root.is_some() => {
                return Err(failed(
                    "a computer on probation can't move a backup the wallet opens to a new key",
                ));
            }
            _ => {
                let established = self.member.established(&this);
                let root = root
                    .or_else(|| current.and_then(|list| list.root.clone()))
                    .filter(|_| established);
                let generation = current
                    .map_or_else(|| self.generation_left(), |list| list.generation)
                    .saturating_add(1);
                Wraps::write(
                    (self.backup, epoch, generation),
                    key.expose(),
                    (&to, root),
                    by,
                )
            }
        };
        let signed = keeping(signed.map_err(failed)?, kept, by)?;
        let bytes = to_cbor(&signed).map_err(failed)?;
        self.store
            .put_side(SHELF, self.backup, &bytes)
            .map_err(refused)?;
        let list: Wraps = from_cbor(signed.payload()).map_err(failed)?;
        Ok(list)
    }
}

/// `signed` with the wraps `kept` beside its own, signed again by `by`.
fn keeping(signed: Signed, kept: Vec<Wrap>, by: &dyn id_core::Signer) -> Result<Signed, WireError> {
    if kept.is_empty() {
        return Ok(signed);
    }
    let mut list: Wraps = from_cbor(signed.payload()).map_err(failed)?;
    list.to.extend(kept);
    let payload = to_cbor(&list).map_err(failed)?;
    Signed::seal(id_core::backup::WRAPS, payload, by).map_err(failed)
}

/// Who opens the backup, as the window shows it: this computer, the
/// computers `list` seals to, and the owner wallet if it does.
pub(crate) fn shown(member: &Member, list: Option<&Wraps>, owner: Option<&Owner>) -> Openers {
    let this = member.this_key();
    let opens = |computer: &super::Computer| {
        computer.key == this
            || list.is_some_and(|list| {
                let fingerprint = computer.key.fingerprint();
                list.to
                    .iter()
                    .any(|w| w.to == Opener::Computer(fingerprint))
            })
    };
    let computers: Vec<Shown> = member
        .computers
        .iter()
        .filter(|computer| opens(computer))
        .map(|computer| Shown {
            id: card::name(&computer.key),
            name: computer.name.clone(),
            this: computer.key == this,
        })
        .collect();
    let wallet = list
        .and_then(|list| list.root.as_ref())
        .map(|root| WalletOpener {
            address: owner.map(wallet::shown).unwrap_or_default(),
            key: u32::try_from(root.number).unwrap_or(u32::MAX),
        });
    Openers {
        only_this_computer: computers.len() <= 1 && wallet.is_none(),
        computers,
        wallet,
    }
}

/// The backup key `list` seals to this computer, if it does.
pub(crate) fn open(list: &Wraps, member: &Member, own: &Secret) -> Option<ArchiveKey> {
    let opener = Opener::Computer(member.this_key().fingerprint());
    key_of(list, list.open(opener, own)?)
}

/// The backup key `list` seals to `root`, if it does.
pub(crate) fn open_by_root(list: &Wraps, root: &id_backup::Root) -> Option<ArchiveKey> {
    key_of(list, list.open_by_root(root)?)
}

fn key_of(list: &Wraps, bytes: Zeroizing<Vec<u8>>) -> Option<ArchiveKey> {
    let secret: [u8; 32] = bytes.as_slice().try_into().ok()?;
    Some(ArchiveKey::new(u32::try_from(list.key).ok()?, secret))
}

/// Another computer of the account the list opens for, which can approve
/// this one: its name.
pub(crate) fn approver(list: &Wraps, member: &Member) -> Option<String> {
    let this = member.this_key();
    member
        .computers
        .iter()
        .filter(|c| c.key != this)
        .find(|c| {
            let fingerprint = c.key.fingerprint();
            list.to
                .iter()
                .any(|w| w.to == Opener::Computer(fingerprint))
        })
        .map(|c| c.name.clone())
}
