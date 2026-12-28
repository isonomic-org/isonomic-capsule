// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The arguments of the calls this client makes. Each is read whole by
//! Vault, in this field order.

use id_core::{PublicKey, Signed};

use crate::codec::{Out, Put};
use crate::wire::{CapsuleId, Checkpoint, PackId, Row};

/// `account.find`: the opening key's lookup name.
pub struct FindArgs {
    pub lookup_name: [u8; 32],
}

/// `account.open`
pub struct OpenArgs {
    /// The account's key log, with this computer's key in it.
    pub log: Vec<Signed>,
    /// A wraps list, or none.
    pub wraps: Vec<u8>,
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

/// `account.undo`: the position in the record's history to go back to.
pub struct UndoArgs {
    pub to: u64,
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

/// Arguments are only ever written here.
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
    OpenArgs => |s, out| out.list(&s.log).bytes(&s.wraps).put(&s.auth).raw(&s.lookup_name).bytes(&s.pointer);
    LogArgs => |s, out| out.list(&s.entries);
    UndoArgs => |s, out| out.u64(s.to);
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
