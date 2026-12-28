// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An account at Vault as a backup uses it: one person's record, found by
//! the finder this computer keeps or by the owner wallet's root, and
//! reached with this computer's key in the account's key log.
//!
//! - A computer that keeps no finder opens a record with the root's public
//!   parts ([`Opening`]), or, holding the root itself, finds the record the
//!   pointer names first: after every other computer is gone, the wallet's
//!   root still finds it.
//! - Each time, this computer's key log goes to Vault if Vault's is not the
//!   same (`log.put`): a computer the owner wallet let in after the others
//!   were lost is let in at Vault by that entry, and saves.
//! - A computer Vault's log doesn't hold reads with the root's backup-auth
//!   key, when it has the root, and saves nothing.

mod packs;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use id_backup::{BackupAuthKey, Root};
use id_core::{PrincipalId, Signed, Signer};

use crate::codec::{Put as _, Take as _};
use crate::error::Error;
use crate::keys::{digest, domain, sha256, Digest, Finder};
use crate::log::{KeyLog, Tip};
use crate::opening::{self, Opening, Sealing};
use crate::session::{self, find, Session};
use crate::transport::Endpoint;
use crate::wire::head::chain;
use crate::wire::{
    body_digest, AccountReply, CapsuleId, CapsuleWraps, Checkpoint, Code, Failure, FindArgs,
    FindReply, HasReply, HeadGetArgs, HeadPutArgs, HeadReply, HeadRow, LogArgs, Op, OpenArgs,
    PackId, PackIds, PackStatus, Purge, Row, UndoArgs, UndoProof, Usage, WrapsArgs,
};

/// Where this computer keeps the finder of its account's record.
pub trait Finders {
    /// The finder, when this computer keeps one.
    fn get(&self) -> Result<Option<Finder>, String>;
    /// Keeps `finder` in place of any other.
    fn keep(&self, finder: &Finder) -> Result<(), String>;
}

/// This computer as the account's key log knows it.
pub struct Me {
    /// Its key in the log, which signs for it.
    pub key: Arc<dyn Signer + Send + Sync>,
    /// The key log as this computer has it, every entry.
    pub log: Vec<Signed>,
    /// Whose log it is.
    pub person: PrincipalId,
    /// Its newest entry.
    pub tip: Tip,
}

/// What signs for this computer at Vault.
enum Seat {
    /// It is in Vault's key log: it saves and reads.
    Computer,
    /// It is not, and holds the root: the backup-auth key reads.
    Root(BackupAuthKey),
    /// It is not, and holds no root: only open reads answer.
    Outside,
}

/// A Capsule in the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capsule {
    pub id: CapsuleId,
    pub deleted: bool,
}

/// A Capsule's heads, checked: each row follows the last, a key of the
/// account's log signed the newest, and the backup-auth key asked for an
/// earlier one to restore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heads {
    /// Oldest first, by position.
    pub rows: Vec<(u64, HeadRow)>,
    /// The position to restore: the newest, unless an undo chose another.
    pub live: u64,
    /// The newest position and its digest, which the next row follows.
    pub newest: (u64, Digest),
}

impl Heads {
    pub fn live_row(&self) -> Option<&HeadRow> {
        self.rows
            .iter()
            .find(|(seq, _)| *seq == self.live)
            .map(|(_, row)| row)
    }
}

/// What the account held when it was last read.
struct Read {
    log: KeyLog,
    /// Each Capsule's wraps list.
    wraps: BTreeMap<CapsuleId, Vec<u8>>,
    usage: Usage,
}

fn lists(wraps: Vec<CapsuleWraps>) -> BTreeMap<CapsuleId, Vec<u8>> {
    wraps.into_iter().map(|w| (w.capsule, w.blob)).collect()
}

pub struct Account {
    session: Session,
    me: Me,
    seat: Seat,
    opening: Opening,
    read: Mutex<Read>,
    /// Why Vault didn't take this computer's key log, when it didn't.
    refused: Option<Failure>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn damaged(what: &str) -> Error {
    Error::Damaged(format!(
        "Cloud Vault's answer doesn't hold together: {what}"
    ))
}

/// The record `finder` names, if there is one.
fn get(endpoint: &dyn Endpoint, finder: &Finder) -> Result<Option<AccountReply>, Error> {
    match session::read(endpoint, finder, Op::AccountGet, &[]) {
        Err(e) if e.code() == Some(Code::NotFound) => Ok(None),
        reply => Ok(Some(AccountReply::from_bytes(&reply?)?)),
    }
}

/// How this computer reaches the account's record.
pub enum Way<'a> {
    /// With the root's public parts, kept since the owner wallet was
    /// linked or last signed.
    Opening(Opening),
    /// With the owner wallet's root itself, while the person signs: it
    /// also finds a record no finder kept here names.
    Root(&'a Root),
}

impl Way<'_> {
    fn opening(&self) -> Opening {
        match self {
            Self::Opening(opening) => opening.clone(),
            Self::Root(root) => Opening::of(root),
        }
    }

    fn root(&self) -> Option<&Root> {
        match self {
            Self::Opening(_) => None,
            Self::Root(root) => Some(root),
        }
    }
}

impl Account {
    /// The account's record: the one this computer keeps the finder of,
    /// else the one the root finds when `way` holds it, else a new one.
    pub fn connect(
        endpoint: Arc<dyn Endpoint>,
        me: Me,
        way: Way<'_>,
        finders: &dyn Finders,
    ) -> Result<Self, Error> {
        let (opening, root) = (way.opening(), way.root());
        let kept = finders.get().map_err(Error::Unreachable)?;
        let found = match &kept {
            Some(finder) => get(&*endpoint, finder)?.map(|reply| (finder.clone(), reply)),
            None => None,
        };
        let found = match (found, root) {
            (Some(found), _) => found,
            (None, Some(root)) => match Self::find(&endpoint, root)? {
                Some(found) => {
                    finders.keep(&found.0).map_err(Error::Unreachable)?;
                    found
                }
                None => Self::open(&endpoint, &me, &opening, kept, finders)?,
            },
            (None, None) => Self::open(&endpoint, &me, &opening, kept, finders)?,
        };
        let (finder, reply) = found;
        if reply.auth != opening.auth {
            return Err(damaged(
                "the account is guarded by another key than the wallet's",
            ));
        }
        let session = Session {
            endpoint,
            finder,
            person: me.person.clone(),
        };
        let mut account = Self {
            session,
            me,
            seat: Seat::Outside,
            opening,
            read: Mutex::new(Read {
                log: reply.log,
                wraps: lists(reply.wraps),
                usage: reply.usage,
            }),
            refused: None,
        };
        account.refused = account.join()?;
        account.seat = match (
            lock(&account.read).log.has(&account.me.key.public_key()),
            root,
        ) {
            (true, _) => Seat::Computer,
            (false, Some(root)) => Seat::Root(root.auth()),
            // Vault serves a computer outside its key log nothing but the
            // open reads: the wallet's root reads for it.
            (false, None) => return Err(Error::NeedsRoot),
        };
        Ok(account)
    }

    /// Why Vault didn't take this computer's key log, when it didn't: it
    /// then reads with the wallet's root and saves nothing.
    pub fn refused(&self) -> Option<&Failure> {
        self.refused.as_ref()
    }

    /// The record the root's pointer names, if one does.
    fn find(
        endpoint: &Arc<dyn Endpoint>,
        root: &Root,
    ) -> Result<Option<(Finder, AccountReply)>, Error> {
        let args = FindArgs {
            lookup_name: root.find(),
        };
        let reply = FindReply::from_bytes(&find(&**endpoint, &args.to_bytes())?)?;
        for version in &reply.versions {
            let Some(secret) = opening::open(&version.blob, Sealing::Pointer, root) else {
                continue;
            };
            let Ok(bytes) = <[u8; 32]>::try_from(secret.as_slice()) else {
                continue;
            };
            let finder = Finder::new(bytes);
            if let Some(reply) = get(&**endpoint, &finder)? {
                return Ok(Some((finder, reply)));
            }
        }
        Ok(None)
    }

    /// Opens a record for the account, under the finder kept here or a new
    /// one, kept before it is sent.
    fn open(
        endpoint: &Arc<dyn Endpoint>,
        me: &Me,
        opening: &Opening,
        kept: Option<Finder>,
        finders: &dyn Finders,
    ) -> Result<(Finder, AccountReply), Error> {
        let finder = match kept {
            Some(finder) => finder,
            None => {
                let finder = Finder::random().map_err(Error::Unreachable)?;
                finders.keep(&finder).map_err(Error::Unreachable)?;
                finder
            }
        };
        let args = OpenArgs {
            log: me.log.clone(),
            wraps: Vec::new(),
            auth: opening.auth.clone(),
            lookup_name: opening.lookup_name,
            pointer: opening
                .seal(Sealing::Pointer, finder.expose())
                .map_err(Error::Unreachable)?,
        };
        let session = Session {
            endpoint: Arc::clone(endpoint),
            finder,
            person: me.person.clone(),
        };
        match session.call(Op::AccountOpen, &args.to_bytes(), &[], &*me.key) {
            Ok(_) => {}
            Err(e) if e.code() == Some(Code::AlreadyOpen) => {}
            // The wallet's name finds another record: only the wallet's
            // root opens its pointer.
            Err(e) if e.code() == Some(Code::NameTaken) => return Err(Error::NeedsRoot),
            Err(e) => return Err(e),
        }
        let reply = get(&**endpoint, &session.finder)?
            .ok_or_else(|| damaged("the account it opened isn't there"))?;
        Ok((session.finder, reply))
    }

    /// Sends this computer's key log when Vault's is not the same: Vault
    /// takes what follows its own, a computer the owner wallet let in
    /// among it. Gives why Vault refused it, if it did.
    fn join(&self) -> Result<Option<Failure>, Error> {
        if lock(&self.read).log.tip() == self.me.tip {
            return Ok(None);
        }
        let args = LogArgs {
            entries: self.me.log.clone(),
        };
        let sent = self
            .session
            .call(Op::LogPut, &args.to_bytes(), &[], &*self.me.key);
        match sent {
            Ok(_) => self.refresh().map(|()| None),
            // A log Vault won't take leaves this computer as it was there:
            // in it, or reading only.
            Err(Error::Refused(why)) => Ok(Some(why)),
            Err(e) => Err(e),
        }
    }

    /// Reads the account again.
    pub fn refresh(&self) -> Result<(), Error> {
        let reply = get(&*self.session.endpoint, &self.session.finder)?
            .ok_or_else(|| damaged("the account is gone"))?;
        if reply.log.state().id != self.me.person {
            return Err(damaged("the account's person changed"));
        }
        if reply.auth != self.opening.auth {
            return Err(damaged(
                "the account is guarded by another key than the wallet's",
            ));
        }
        *lock(&self.read) = Read {
            log: reply.log,
            wraps: lists(reply.wraps),
            usage: reply.usage,
        };
        Ok(())
    }

    /// Whether this computer saves here: Vault's key log holds its key.
    pub fn saves(&self) -> bool {
        matches!(self.seat, Seat::Computer)
    }

    /// As last read. Never calls Vault.
    pub fn usage(&self) -> Usage {
        lock(&self.read).usage
    }

    fn signer(&self) -> &dyn Signer {
        match &self.seat {
            Seat::Root(auth) => auth,
            Seat::Computer | Seat::Outside => &*self.me.key,
        }
    }

    fn computer(&self) -> Result<(), Error> {
        match self.saves() {
            true => Ok(()),
            false => Err(Error::ReadOnly),
        }
    }

    fn call(&self, op: Op, args: &[u8], payload: &[u8]) -> Result<Vec<u8>, Error> {
        self.session.call(op, args, payload, self.signer())
    }

    /// The Capsules in the account.
    pub fn capsules(&self) -> Result<Vec<Capsule>, Error> {
        let reply = get(&*self.session.endpoint, &self.session.finder)?
            .ok_or_else(|| damaged("the account is gone"))?;
        let capsules = reply.capsules.iter().map(|c| Capsule {
            id: c.id,
            deleted: c.deleted_at.is_some(),
        });
        Ok(capsules.collect())
    }

    /// Which of `ids` the account holds, in order.
    pub fn has(&self, ids: &[PackId]) -> Result<Vec<bool>, Error> {
        let args = PackIds { ids: ids.to_vec() };
        let reply = HasReply::from_bytes(&self.call(Op::PackHas, &args.to_bytes(), &[])?)?;
        if reply.packs.len() != ids.len() {
            return Err(damaged("it answered for other packs than were asked"));
        }
        Ok(reply
            .packs
            .iter()
            .map(|p| *p == PackStatus::Present)
            .collect())
    }

    /// The heads of `capsule`, checked, or None before its first.
    pub fn heads(&self, capsule: &CapsuleId) -> Result<Option<Heads>, Error> {
        let args = HeadGetArgs { capsule: *capsule };
        let reply = match self.call(Op::HeadGet, &args.to_bytes(), &[]) {
            Err(e) if e.code() == Some(Code::NotFound) => return Ok(None),
            other => HeadReply::from_bytes(&other?)?,
        };
        let Some(checkpoint) = &reply.checkpoint else {
            return match reply.rows.is_empty() {
                true => Ok(None),
                false => Err(damaged("heads without a checkpoint")),
            };
        };
        let newest = chain(capsule, &reply.rows)
            .ok_or_else(|| damaged("the heads don't follow one another"))?;
        if newest != (checkpoint.seq, checkpoint.head) || checkpoint.stream != *capsule {
            return Err(damaged("the checkpoint isn't over the newest head"));
        }
        self.signed_by_the_account(checkpoint)?;
        if reply.live != checkpoint.seq && !self.undo_holds(reply.undone.as_ref(), checkpoint) {
            return Err(damaged(
                "an earlier head is to be restored, and the wallet didn't ask",
            ));
        }
        let rows = reply
            .rows
            .iter()
            .map(|r| Ok((r.seq, HeadRow::from_bytes(&r.payload)?)));
        let rows = rows.collect::<Result<Vec<_>, Error>>()?;
        if !rows.iter().any(|(seq, _)| *seq == reply.live) {
            return Err(damaged("the head to restore isn't among them"));
        }
        Ok(Some(Heads {
            rows,
            live: reply.live,
            newest,
        }))
    }

    /// Whether a key of the account's log signed `checkpoint`: as last
    /// read, or after reading again, for a computer let in since.
    fn signed_by_the_account(&self, checkpoint: &Checkpoint) -> Result<(), Error> {
        if checkpoint.holds(&lock(&self.read).log) {
            return Ok(());
        }
        self.refresh()?;
        match checkpoint.holds(&lock(&self.read).log) {
            true => Ok(()),
            false => Err(damaged("no computer of the account signed the newest head")),
        }
    }

    /// Whether the root's backup-auth key asked for the undo `proof` is
    /// of, for this record, after the newest head was signed.
    fn undo_holds(&self, proof: Option<&UndoProof>, newest: &Checkpoint) -> bool {
        proof.is_some_and(|proof| {
            let request = id_core::backup::Request::open(&proof.request);
            let leaf: id_core::Digest = self.session.finder.leaf().into();
            *proof.request.signer() == self.opening.auth
                && request.is_ok_and(|request| {
                    request.op == Op::AccountUndo.signed_name()
                        && request.person == self.me.person
                        && request.leaf == leaf
                        && request.at >= newest.at
                        && request.body == body_digest(&proof.args, &sha256(&[]), 0)
                })
        })
    }

    /// Writes the row after `after` (the newest position and digest, or
    /// None for the first): the engine's head, the pack it names as its
    /// list, and `name` sealed to the root as the label.
    pub fn put_head(
        &self,
        capsule: &CapsuleId,
        after: Option<(u64, Digest)>,
        engine_head: Vec<u8>,
        root: PackId,
        name: &str,
    ) -> Result<(), Error> {
        self.computer()?;
        let (tip, wraps) = {
            let read = lock(&self.read);
            let list = read.wraps.get(capsule).map_or(&[][..], Vec::as_slice);
            (read.log.tip(), digest(domain::WRAPS, list))
        };
        let row = HeadRow {
            head: engine_head,
            root,
            tip,
            wraps,
        };
        let (seq, prev) = after.unwrap_or_default();
        let row = Row {
            seq: seq + 1,
            prev,
            payload: row.to_bytes(),
        };
        let at = (row.seq, row.digest(capsule));
        let now = self.session.endpoint.now();
        let person = self.me.person.clone();
        let checkpoint = Checkpoint::sign(person, *capsule, at, now, &*self.me.key)
            .map_err(Error::Unreachable)?;
        let args = HeadPutArgs {
            capsule: *capsule,
            rows: vec![row],
            checkpoint,
            label: self
                .opening
                .seal(Sealing::Label, name.as_bytes())
                .map_err(Error::Unreachable)?,
        };
        self.call(Op::HeadPut, &args.to_bytes(), &[]).map(drop)
    }

    /// `capsule`'s wraps list, as last read, if it has one.
    pub fn wraps(&self, capsule: &CapsuleId) -> Option<Vec<u8>> {
        lock(&self.read).wraps.get(capsule).cloned()
    }

    /// Keeps `blob` as `capsule`'s wraps list. When another list got there
    /// first ([`Code::Contended`]), the account is read again before the
    /// error comes back, so the next list follows the one there now.
    pub fn put_wraps(&self, capsule: &CapsuleId, blob: Vec<u8>) -> Result<(), Error> {
        self.computer()?;
        let args = WrapsArgs {
            capsule: *capsule,
            blob: blob.clone(),
        };
        match self.call(Op::WrapsPut, &args.to_bytes(), &[]) {
            Ok(_) => {
                lock(&self.read).wraps.insert(*capsule, blob);
                Ok(())
            }
            Err(e) if e.code() == Some(Code::Contended) => {
                self.refresh()?;
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    /// Takes the record back to position `to` of its history, signed by
    /// the root's backup-auth key: nothing else may.
    pub fn undo(&self, root: &Root, to: u64) -> Result<(), Error> {
        self.by_root(root, Op::AccountUndo, &UndoArgs { to }.to_bytes())
    }

    /// Takes `what` away at once, signed by the root's backup-auth key.
    pub fn purge(&self, root: &Root, what: &Purge) -> Result<(), Error> {
        self.by_root(root, Op::Purge, &what.to_bytes())
    }

    fn by_root(&self, root: &Root, op: Op, args: &[u8]) -> Result<(), Error> {
        let auth = root.auth();
        if auth.public_key() != self.opening.auth {
            return Err(Error::NeedsRoot);
        }
        self.session.call(op, args, &[], &auth)?;
        self.refresh()
    }
}
