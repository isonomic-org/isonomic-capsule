// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The arguments of the calls this client makes. Each is read whole by
//! Vault, in this field order.

use id_core::{PublicKey, Signed};

use crate::codec::{In, Malformed, Out, Put, Take};
use crate::log::MAX_ENTRIES;
use crate::wire::{limits, CapsuleId, CapsuleWraps, Checkpoint, PackId, Row};

/// `account.find`: the opening key's lookup name.
pub struct FindArgs {
    pub lookup_name: [u8; 32],
}

/// `account.open`
pub struct OpenArgs {
    /// The account's key log, with this computer's key in it.
    pub log: Vec<Signed>,
    /// One wraps list per Capsule, in ascending order of ID.
    pub wraps: Vec<CapsuleWraps>,
    /// The key that alone may undo and purge: the root's backup-auth key.
    pub auth: PublicKey,
    pub lookup_name: [u8; 32],
    /// The finder, sealed to the root.
    pub pointer: Vec<u8>,
}

/// `log.put`: the whole log, or the part after what Vault holds.
pub struct LogArgs {
    pub entries: Vec<Signed>,
}

/// The earlier head the owner authorizes for this Capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoCapsule {
    pub capsule: CapsuleId,
    pub live: u64,
}

/// `account.undo`: the history position and all earlier heads it selects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoArgs {
    pub to: u64,
    pub capsules: Vec<UndoCapsule>,
}

/// `purge`: what goes at once.
pub enum Purge {
    Packs(Vec<PackId>),
    Capsule(CapsuleId),
}

/// `wraps.put`: one Capsule's wraps list.
pub struct WrapsArgs {
    pub capsule: CapsuleId,
    pub blob: Vec<u8>,
}

/// `pack.has`
pub struct PackIds {
    pub ids: Vec<PackId>,
}

/// `pack.get`: a range of a pack.
pub struct PackGetArgs {
    pub id: PackId,
    pub start: u64,
    pub len: u64,
}

/// `pack.link`: a pack to send by link, and its length.
pub struct PackLinkArgs {
    pub id: PackId,
    pub len: u64,
}

/// `pack.sent`: the pack sent, its length, and the `until` of the link it
/// was sent by.
pub struct PackSentArgs {
    pub id: PackId,
    pub len: u64,
    pub until: u64,
}

/// `pack.fetch`: a pack whole.
pub struct PackFetchArgs {
    pub id: PackId,
}

/// `head.put`: one row after the newest, and the checkpoint over it.
pub struct HeadPutArgs {
    pub capsule: CapsuleId,
    pub rows: Vec<Row>,
    pub checkpoint: Checkpoint,
    /// The Capsule's name, sealed.
    pub label: Vec<u8>,
}

/// `head.get`
pub struct HeadGetArgs {
    pub capsule: CapsuleId,
}

/// Write arguments in the order the service reads them.
macro_rules! args {
    ($($name:ident => |$s:ident, $out:ident| $body:expr;)*) => {$(
        impl Put for $name {
            fn write(&self, $out: &mut Out) {
                let $s = self;
                $body;
            }
        }
    )*};
}

args! {
    FindArgs => |s, out| out.raw(&s.lookup_name);
    OpenArgs => |s, out| out.list(&s.log).list(&s.wraps).put(&s.auth).raw(&s.lookup_name).bytes(&s.pointer);
    LogArgs => |s, out| out.list(&s.entries);
    CapsuleWraps => |s, out| out.raw(&s.capsule).bytes(&s.blob);
    UndoCapsule => |s, out| out.raw(&s.capsule).u64(s.live);
    UndoArgs => |s, out| out.u64(s.to).list(&s.capsules);
    Purge => |s, out| match s {
        Purge::Packs(ids) => out.u8(1).list(ids),
        Purge::Capsule(id) => out.u8(2).raw(id),
    };
    WrapsArgs => |s, out| out.raw(&s.capsule).bytes(&s.blob);
    PackIds => |s, out| out.list(&s.ids);
    PackGetArgs => |s, out| out.raw(&s.id).u64(s.start).u64(s.len);
    PackLinkArgs => |s, out| out.raw(&s.id).u64(s.len);
    PackSentArgs => |s, out| out.raw(&s.id).u64(s.len).u64(s.until);
    PackFetchArgs => |s, out| out.raw(&s.id);
    HeadPutArgs => |s, out| out.raw(&s.capsule).list(&s.rows).put(&s.checkpoint).bytes(&s.label);
    HeadGetArgs => |s, out| out.raw(&s.capsule);
}

/// Reject duplicate IDs too. Reordering an input would change its signed bytes.
fn ordered<T>(list: &[T], id: impl Fn(&T) -> CapsuleId) -> Result<(), Malformed> {
    if list.len() > limits::CAPSULES {
        return Err(Malformed::TooLong);
    }
    if list.windows(2).any(|w| id(&w[0]) >= id(&w[1])) {
        return Err(Malformed::BadValue);
    }
    Ok(())
}

pub(super) fn check_wraps(wraps: &[CapsuleWraps]) -> Result<(), Malformed> {
    ordered(wraps, |w| w.capsule)?;
    if wraps.iter().any(|w| w.blob.len() > limits::WRAPS_BYTES) {
        return Err(Malformed::TooLong);
    }
    Ok(())
}

impl OpenArgs {
    /// Validate lengths and order before signing this opening.
    pub fn checked_bytes(&self) -> Result<Vec<u8>, Malformed> {
        if self.log.len() > MAX_ENTRIES || self.pointer.len() > limits::POINTER_BYTES {
            return Err(Malformed::TooLong);
        }
        check_wraps(&self.wraps)?;
        Ok(self.to_bytes())
    }
}

impl Take for OpenArgs {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let log = from.list(MAX_ENTRIES)?;
        let wraps = from.list(limits::CAPSULES)?;
        check_wraps(&wraps)?;
        Ok(Self {
            log,
            wraps,
            auth: from.get()?,
            lookup_name: from.array()?,
            pointer: from.bytes(limits::POINTER_BYTES)?,
        })
    }
}

impl UndoArgs {
    /// Validate the exact list of heads before asking the owner to sign it.
    pub fn checked_bytes(&self) -> Result<Vec<u8>, Malformed> {
        ordered(&self.capsules, |c| c.capsule)?;
        Ok(self.to_bytes())
    }

    pub(crate) fn names(&self, capsule: &CapsuleId, live: u64) -> bool {
        self.capsules
            .iter()
            .any(|c| c.capsule == *capsule && c.live == live)
    }
}

impl Take for UndoCapsule {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            capsule: from.array()?,
            live: from.u64()?,
        })
    }
}

impl Take for UndoArgs {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let to = from.u64()?;
        let capsules = from.list::<UndoCapsule>(limits::CAPSULES)?;
        ordered(&capsules, |c| c.capsule)?;
        Ok(Self { to, capsules })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position(id: u8, live: u64) -> UndoCapsule {
        UndoCapsule {
            capsule: [id; 32],
            live,
        }
    }

    #[test]
    fn a_target_alone_is_never_an_undo() {
        let args = UndoArgs {
            to: 17,
            capsules: vec![],
        };
        let bytes = args.checked_bytes().unwrap();
        assert_eq!(bytes, Out::new().u64(17).u32(0).done());
        assert_eq!(UndoArgs::from_bytes(&bytes).unwrap(), args);
        assert!(UndoArgs::from_bytes(&bytes[..8]).is_err());
    }

    #[test]
    fn a_proof_names_both_the_stream_and_its_exact_head() {
        let args = UndoArgs {
            to: 24,
            capsules: vec![
                position(1, 5),
                position(2, 6),
                position(3, 7),
                position(4, 8),
            ],
        };
        let mut bytes = args.checked_bytes().unwrap();
        assert_eq!(bytes.len(), limits::UNDO_ARGS_BYTES);
        let parsed = UndoArgs::from_bytes(&bytes).unwrap();
        assert_eq!(parsed, args);
        assert!(parsed.names(&[2; 32], 6));
        assert!(!parsed.names(&[2; 32], 5));
        assert!(!parsed.names(&[9; 32], 6));
        bytes.push(0);
        assert_eq!(UndoArgs::from_bytes(&bytes), Err(Malformed::Trailing));
    }

    #[test]
    fn undo_rejects_duplicate_descending_and_excess_positions() {
        for ids in [vec![1, 1], vec![2, 1], vec![1, 2, 3, 4, 5]] {
            let args = UndoArgs {
                to: 7,
                capsules: ids.into_iter().map(|i| position(i, 3)).collect(),
            };
            assert!(args.checked_bytes().is_err());
            assert!(UndoArgs::from_bytes(&args.to_bytes()).is_err());
        }
    }
}
