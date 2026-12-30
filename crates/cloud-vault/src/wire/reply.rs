// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the calls this client makes answer. Parts a backup doesn't use
//! (proofs of statements, the history of changes) are read past whole, so
//! a reply is still read to its last byte.

use id_core::log::Outcome;
use id_core::{PublicKey, Signed};

use crate::codec::{In, Malformed, Take};
use crate::keys::Digest;
use crate::log::{KeyLog, Tip};
use crate::wire::{limits, CapsuleId, Checkpoint, Row, UndoArgs};

const MANY: usize = usize::MAX;

/// One version of a pointer: the finder, sealed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointerVersion {
    pub at: u64,
    pub blob: Vec<u8>,
}

/// `account.find`, newest first. Empty for a name nobody uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindReply {
    pub versions: Vec<PointerVersion>,
}

/// What a pack's name holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackStatus {
    Absent,
    Present,
    /// Deleted, and still readable for a while.
    Deleted,
}

/// `pack.has`, in the order asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HasReply {
    pub packs: Vec<PackStatus>,
}

/// One Capsule in the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapsuleInfo {
    pub id: CapsuleId,
    pub seq: u64,
    pub head: Digest,
    /// The row to restore: `seq`, unless an undo chose an earlier one.
    pub live: u64,
    pub label: Vec<u8>,
    pub deleted_at: Option<u64>,
}

/// What the account holds and has cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    /// Bytes stored, deleted packs included.
    pub stored_bytes: u64,
    pub restored_bytes: u64,
    pub accrued: u64,
    pub paid_until: Option<u64>,
    pub state: u8,
}

/// `account.get`
#[derive(Clone, Debug)]
pub struct AccountReply {
    pub state: u8,
    pub moved: bool,
    pub position: u64,
    /// The key log Vault holds, every signature checked as it was read.
    pub log: KeyLog,
    /// The backup-auth key of the root that opens the backup.
    pub auth: PublicKey,
    /// Each Capsule's wraps list, for those that have one.
    pub wraps: Vec<CapsuleWraps>,
    pub capsules: Vec<CapsuleInfo>,
    /// Positions still available for undo and the earlier heads they select.
    pub undo_names: Vec<UndoArgs>,
    pub usage: Usage,
}

/// A request to send to storage as it is, until `until`: `PUT` with the
/// pack as its body after `pack.link`, `GET` with none after `pack.fetch`.
/// Whoever holds it can send or read the pack, so it goes nowhere else, and
/// this client prints it nowhere.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// When it ends, in Vault's Unix seconds. `pack.sent` names it again.
    pub until: u64,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the address or the headers: they carry the signature.
        write!(f, "Link({} until {})", self.method, self.until)
    }
}

/// `pack.fetch`: the pack's bytes, or none and a link for one too big for
/// a reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchReply {
    pub bytes: Vec<u8>,
    pub link: Option<Link>,
}

/// `log.put`: what the entries led to, and the newest applied entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogReply {
    pub outcome: Outcome,
    pub tip: Tip,
}

/// The request behind an undo, signed by the backup-auth key, so that a
/// restore need not take Vault's word that an earlier head is the one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoProof {
    pub request: Signed,
    pub args: Vec<u8>,
}

/// `head.get`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadReply {
    pub rows: Vec<Row>,
    pub checkpoint: Option<Checkpoint>,
    pub live: u64,
    pub undone: Option<UndoProof>,
}

impl Take for PointerVersion {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            at: from.u64()?,
            blob: from.bytes(limits::POINTER_BYTES)?,
        })
    }
}

impl Take for FindReply {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            versions: from.list(MANY)?,
        })
    }
}

impl Take for PackStatus {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        match from.u8()? {
            0 => Ok(Self::Absent),
            1 => Ok(Self::Present),
            2 => Ok(Self::Deleted),
            _ => Err(Malformed::BadValue),
        }
    }
}

impl Take for HasReply {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            packs: from.list(limits::PACK_IDS)?,
        })
    }
}

impl Take for CapsuleInfo {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            id: from.array()?,
            seq: from.u64()?,
            head: from.get()?,
            live: from.u64()?,
            label: from.bytes(limits::LABEL_BYTES)?,
            deleted_at: from.maybe()?,
        })
    }
}

fn state(from: &mut In<'_>) -> Result<u8, Malformed> {
    let state = from.u8()?;
    (state < 6).then_some(state).ok_or(Malformed::BadValue)
}

impl Take for Usage {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            stored_bytes: from.u64()?,
            restored_bytes: from.u64()?,
            accrued: from.u64()?,
            paid_until: from.maybe()?,
            state: state(from)?,
        })
    }
}

/// One Capsule's wraps list, as the account holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapsuleWraps {
    pub capsule: CapsuleId,
    pub blob: Vec<u8>,
}

impl Take for CapsuleWraps {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            capsule: from.array()?,
            blob: from.bytes(limits::WRAPS_BYTES)?,
        })
    }
}

fn past_wraps(from: &mut In<'_>) -> Result<(), Malformed> {
    let n = from.u32()?;
    for _ in 0..n {
        from.take(32)?;
        from.u64()?;
        from.bytes(limits::WRAPS_BYTES)?;
    }
    Ok(())
}

fn past_history(from: &mut In<'_>) -> Result<(), Malformed> {
    let n = from.u32()?;
    for _ in 0..n {
        from.u64()?;
        from.u64()?;
        from.bytes(32)?;
        from.take(32)?;
    }
    Ok(())
}

impl Take for AccountReply {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let state = state(from)?;
        let moved = from.flag()?;
        let position = from.u64()?;
        let log = from.get()?;
        let auth = from.get()?;
        let wraps = from.list(limits::CAPSULES)?;
        super::args::check_wraps(&wraps)?;
        past_wraps(from)?;
        let capsules = from.list(MANY)?;
        past_history(from)?;
        let undo_names = from.list::<UndoArgs>(MANY)?;
        if undo_names.windows(2).any(|w| w[0].to >= w[1].to) {
            return Err(Malformed::BadValue);
        }
        let usage = from.get()?;
        Ok(Self {
            state,
            moved,
            position,
            log,
            auth,
            wraps,
            capsules,
            undo_names,
            usage,
        })
    }
}

impl Take for LogReply {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let outcome = match from.u8()? {
            0 => Outcome::Unchanged,
            1 => Outcome::Advanced,
            2 => Outcome::Held(from.get::<Digest>()?.into()),
            3 => Outcome::Forked(from.u64()?),
            4 => Outcome::Switched,
            _ => return Err(Malformed::BadValue),
        };
        Ok(Self {
            outcome,
            tip: from.get()?,
        })
    }
}

impl Take for UndoProof {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            request: from.get()?,
            args: from.bytes(limits::UNDO_ARGS_BYTES)?,
        })
    }
}

/// The proof that a statement covers the head, which this client doesn't
/// check yet: read past.
fn past_anchored(from: &mut In<'_>) -> Result<(), Malformed> {
    if !from.flag()? {
        return Ok(());
    }
    // The statement: service, number, root, previous, block, block time,
    // the machine's key and signature, its quote.
    from.take(32 + 8 + 32 + 32 + 32 + 8 + 32 + 64)?;
    from.bytes(limits::QUOTE_BYTES)?;
    if from.flag()? {
        from.flag()?;
        from.take(8 + 32 + 32)?;
        let n = from.u32()?;
        for _ in 0..n {
            from.take(32 + 8 + 32)?;
        }
    }
    from.take(32)?;
    let n = from.u32()?;
    from.take(32 * usize::try_from(n).map_err(|_| Malformed::TooLong)?)?;
    Ok(())
}

/// Text a link carries: an HTTP method, address or header.
fn text(from: &mut In<'_>, max: usize) -> Result<String, Malformed> {
    String::from_utf8(from.bytes(max)?).map_err(|_| Malformed::BadValue)
}

impl Take for Link {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let method = text(from, limits::LINK_HEADER_BYTES)?;
        let url = text(from, limits::LINK_URL_BYTES)?;
        let headers = from.list::<LinkHeader>(limits::LINK_HEADERS)?;
        Ok(Self {
            method,
            url,
            headers: headers.into_iter().map(|h| (h.0, h.1)).collect(),
            until: from.u64()?,
        })
    }
}

/// One header of a link: its name and value.
struct LinkHeader(String, String);

impl Take for LinkHeader {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self(
            text(from, limits::LINK_HEADER_BYTES)?,
            text(from, limits::LINK_HEADER_BYTES)?,
        ))
    }
}

impl Take for FetchReply {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            bytes: from.bytes(limits::PACK_BYTES)?,
            link: from.maybe()?,
        })
    }
}

impl Take for HeadReply {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let rows = from.list(MANY)?;
        let checkpoint = from.maybe()?;
        let live = from.u64()?;
        let undone = from.maybe()?;
        past_anchored(from)?;
        Ok(Self {
            rows,
            checkpoint,
            live,
            undone,
        })
    }
}
