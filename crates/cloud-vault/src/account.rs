// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An account at Vault as a backup uses it: opened by this computer, or
//! read with the opening key on a computer that isn't in it.

use std::sync::{Arc, Mutex, PoisonError};

use zeroize::Zeroizing;

use crate::codec::{Put as _, Take as _};
use crate::error::Error;
use crate::identity::{Computer, Opening};
use crate::keys::{digest, domain, Digest, SignKey};
use crate::log::Log;
use crate::seal::{open_list, seal_list, OpenKey};
use crate::session::{find, Session};
use crate::transport::Endpoint;
use crate::wire::head::chain;
use crate::wire::{
    AccountReply, CapsuleId, Checkpoint, Code, FindArgs, FindReply, HasReply, HeadGetArgs,
    HeadPutArgs, HeadReply, HeadRow, Op, OpenArgs, PackGetArgs, PackId, PackIds, PackStatus, Row,
    Usage, WrapsArgs,
};

/// Where this computer keeps the seed of its keys at Vault.
pub trait Seeds {
    /// The seed, when this computer has one.
    fn get(&self) -> Result<Option<Zeroizing<[u8; 32]>>, String>;
    /// Makes a seed and keeps it, for this computer's first account.
    fn make(&self) -> Result<Zeroizing<[u8; 32]>, String>;
}

/// Who this computer is to the account.
enum Seat {
    /// One of its devices: it saves and reads.
    Computer(Computer),
    /// It holds the opening key alone: it reads.
    Reader,
}

/// A Capsule in the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capsule {
    pub id: CapsuleId,
    /// The engine's name for it, when this computer can open its label.
    pub name: Option<String>,
    pub deleted: bool,
}

/// A Capsule's heads, checked: each row follows the last and a device of
/// the account signed the newest.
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

pub struct Account {
    session: Session,
    seat: Seat,
    opening: Opening,
    log: Mutex<Log>,
    wraps: Mutex<Vec<u8>>,
    usage: Mutex<Option<Usage>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn damaged(what: &str) -> Error {
    Error::Damaged(format!(
        "Cloud Vault's answer doesn't hold together: {what}"
    ))
}

impl Account {
    /// The account this computer saves to, opened at the first use; or,
    /// when the opening key's account was opened by another computer, that
    /// one to read.
    pub fn connect(
        endpoint: Arc<dyn Endpoint>,
        opening: Opening,
        seeds: &dyn Seeds,
    ) -> Result<Self, Error> {
        let seed = match seeds.get().map_err(Error::Unreachable)? {
            Some(seed) => seed,
            None => match Self::pointed(&*endpoint, &opening)? {
                Some(finder) => return Self::reader(endpoint, opening, finder),
                None => seeds.make().map_err(Error::Unreachable)?,
            },
        };
        let computer = Computer::from_seed(&seed);
        match Self::open(Arc::clone(&endpoint), &opening, &computer) {
            Err(e) if e.code() == Some(Code::NameTaken) => {
                let finder = Self::pointed(&*endpoint, &opening)?
                    .ok_or_else(|| damaged("the kit's name is taken by nothing"))?;
                Self::reader(endpoint, opening, finder)
            }
            Err(e) => Err(e),
            Ok(session) => {
                let print = computer.print();
                let account = Self::with(session, Seat::Computer(computer), opening)?;
                if !lock(&account.log).devices.contains_key(&print) {
                    return Err(damaged("this computer isn't in its own account"));
                }
                Ok(account)
            }
        }
    }

    /// Opens this computer's account, or finds it open already.
    fn open(
        endpoint: Arc<dyn Endpoint>,
        opening: &Opening,
        computer: &Computer,
    ) -> Result<Session, Error> {
        let entry = computer.first_entry(opening);
        let log = Log::read(std::slice::from_ref(&entry))
            .map_err(|_| damaged("this computer's key log"))?;
        let finder = computer.finder();
        let readers = [opening.sealing().public(), computer.seal.public()];
        let args = OpenArgs {
            log: vec![entry],
            wraps: Vec::new(),
            authority: opening.authority().public(),
            lookup_name: opening.lookup_name(),
            pointer: seal_list(finder.expose(), &readers).map_err(Error::Unreachable)?,
        };
        let session = Session {
            endpoint,
            finder,
            person: log.person,
        };
        match session.call(Op::AccountOpen, &args.to_bytes(), &[], &computer.sign) {
            Ok(_) => Ok(session),
            Err(e) if e.code() == Some(Code::AlreadyOpen) => Ok(session),
            Err(e) => Err(e),
        }
    }

    /// The finder the opening key's pointer holds, if it names an account.
    fn pointed(
        endpoint: &dyn Endpoint,
        opening: &Opening,
    ) -> Result<Option<crate::keys::Finder>, Error> {
        let args = FindArgs {
            lookup_name: opening.lookup_name(),
        };
        let reply = FindReply::from_bytes(&find(endpoint, &args.to_bytes())?)?;
        let sealing = opening.sealing();
        let opened = reply
            .versions
            .iter()
            .find_map(|v| open_list(&v.blob, &sealing));
        Ok(opened
            .and_then(|bytes| <[u8; 32]>::try_from(&bytes[..]).ok())
            .map(crate::keys::Finder::new))
    }

    fn reader(
        endpoint: Arc<dyn Endpoint>,
        opening: Opening,
        finder: crate::keys::Finder,
    ) -> Result<Self, Error> {
        let session = Session {
            endpoint,
            finder,
            person: Default::default(),
        };
        Self::with(session, Seat::Reader, opening)
    }

    /// Reads the account once, so that its log, wraps and usage are known.
    fn with(mut session: Session, seat: Seat, opening: Opening) -> Result<Self, Error> {
        let reply = Self::get(&session, &opening)?;
        let log = Log::read(&reply.log).map_err(|_| damaged("the account's key log"))?;
        session.person = log.person;
        Ok(Self {
            session,
            seat,
            opening,
            log: Mutex::new(log),
            wraps: Mutex::new(reply.wraps),
            usage: Mutex::new(Some(reply.usage)),
        })
    }

    fn get(session: &Session, opening: &Opening) -> Result<AccountReply, Error> {
        let reply = session.call(Op::AccountGet, &[], &[], &opening.authority())?;
        Ok(AccountReply::from_bytes(&reply)?)
    }

    /// Reads the account again.
    pub fn refresh(&self) -> Result<AccountReply, Error> {
        let reply = Self::get(&self.session, &self.opening)?;
        let log = Log::read(&reply.log).map_err(|_| damaged("the account's key log"))?;
        if log.person != self.session.person {
            return Err(damaged("the account's person changed"));
        }
        *lock(&self.log) = log;
        lock(&self.wraps).clone_from(&reply.wraps);
        *lock(&self.usage) = Some(reply.usage);
        Ok(reply)
    }

    /// Whether this computer is one of the account's devices.
    pub fn saves(&self) -> bool {
        matches!(self.seat, Seat::Computer(_))
    }

    /// As last read. Never calls Vault.
    pub fn usage(&self) -> Option<Usage> {
        *lock(&self.usage)
    }

    /// Runs `f` with the key this computer signs with.
    fn signed<T>(&self, f: impl FnOnce(&SignKey) -> T) -> T {
        match &self.seat {
            Seat::Computer(c) => f(&c.sign),
            Seat::Reader => f(&self.opening.authority()),
        }
    }

    fn computer(&self) -> Result<&Computer, Error> {
        match &self.seat {
            Seat::Computer(c) => Ok(c),
            Seat::Reader => Err(Error::ReadOnly),
        }
    }

    fn call(&self, op: Op, args: &[u8], payload: &[u8]) -> Result<Vec<u8>, Error> {
        self.signed(|key| self.session.call(op, args, payload, key))
    }

    /// What this computer opens sealed things with.
    fn open_key(&self) -> OpenKey {
        match &self.seat {
            Seat::Computer(c) => c.seal.clone(),
            Seat::Reader => self.opening.sealing(),
        }
    }

    /// The Capsules in the account.
    pub fn capsules(&self) -> Result<Vec<Capsule>, Error> {
        let reply = self.refresh()?;
        let key = self.open_key();
        let named = reply.capsules.iter().map(|c| Capsule {
            id: c.id,
            name: open_list(&c.label, &key).and_then(|b| String::from_utf8(b.to_vec()).ok()),
            deleted: c.deleted_at.is_some(),
        });
        Ok(named.collect())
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

    /// Stores a pack under its SHA-256.
    pub fn put_pack(&self, id: PackId, bytes: &[u8]) -> Result<(), Error> {
        self.computer()?;
        self.call(Op::PackPut, &id, bytes).map(drop)
    }

    /// A whole pack.
    pub fn get_pack(&self, id: PackId) -> Result<Vec<u8>, Error> {
        let args = PackGetArgs {
            id,
            start: 0,
            len: u64::MAX,
        };
        self.call(Op::PackGet, &args.to_bytes(), &[])
    }

    /// The heads of `capsule`, checked, or None before its first.
    pub fn heads(&self, capsule: &CapsuleId) -> Result<Option<Heads>, Error> {
        let args = HeadGetArgs { capsule: *capsule };
        let reply = match self.call(Op::HeadGet, &args.to_bytes(), &[]) {
            Err(e) if e.code() == Some(Code::NotFound) => return Ok(None),
            other => HeadReply::from_bytes(&other?)?,
        };
        let Some(checkpoint) = reply.checkpoint else {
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
        // A device added since this computer last read the log.
        if !checkpoint.holds(&lock(&self.log)) {
            self.refresh()?;
            if !checkpoint.holds(&lock(&self.log)) {
                return Err(damaged("no device of the account signed the newest head"));
            }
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

    /// Writes the row after `after` (the newest position and digest, or
    /// None for the first): the engine's head, the pack it names as its
    /// list, and `name` sealed as the label.
    pub fn put_head(
        &self,
        capsule: &CapsuleId,
        after: Option<(u64, Digest)>,
        engine_head: Vec<u8>,
        root: PackId,
        name: &str,
    ) -> Result<(), Error> {
        let computer = self.computer()?;
        let row = HeadRow {
            head: engine_head,
            root,
            tip: lock(&self.log).tip,
            wraps: digest(domain::WRAPS, &lock(&self.wraps)),
        };
        let (seq, prev) = after.unwrap_or_default();
        let row = Row {
            seq: seq + 1,
            prev,
            payload: row.to_bytes(),
        };
        let at = (row.seq, row.digest(capsule));
        let now = self.session.endpoint.now();
        let checkpoint = Checkpoint::sign(self.session.person, *capsule, at, now, &computer.sign);
        let readers = [self.opening.sealing().public(), computer.seal.public()];
        let args = HeadPutArgs {
            capsule: *capsule,
            rows: vec![row],
            checkpoint,
            label: seal_list(name.as_bytes(), &readers).map_err(Error::Unreachable)?,
        };
        self.call(Op::HeadPut, &args.to_bytes(), &[]).map(drop)
    }

    /// The wraps blob, as last read: bytes Vault keeps for the engine.
    pub fn wraps(&self) -> Vec<u8> {
        lock(&self.wraps).clone()
    }

    pub fn put_wraps(&self, blob: Vec<u8>) -> Result<(), Error> {
        self.computer()?;
        let args = WrapsArgs { blob: blob.clone() };
        self.call(Op::WrapsPut, &args.to_bytes(), &[])?;
        *lock(&self.wraps) = blob;
        Ok(())
    }
}
