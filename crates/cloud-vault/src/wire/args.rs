// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The arguments of the calls this client makes. Each is read whole by
//! Vault, in this field order.

use crate::codec::{Out, Put};
use crate::keys::VerifyKey;
use crate::log::Entry;
use crate::wire::{CapsuleId, Checkpoint, PackId, Row};

/// `account.find`: the opening key's lookup name.
pub struct FindArgs {
    pub lookup_name: [u8; 32],
}

/// `account.open`
pub struct OpenArgs {
    pub log: Vec<Entry>,
    pub wraps: Vec<u8>,
    /// The key that may undo and purge: the opening key's.
    pub authority: VerifyKey,
    pub lookup_name: [u8; 32],
    /// The finder, sealed for those who may read it.
    pub pointer: Vec<u8>,
}

/// `wraps.put`
pub struct WrapsArgs {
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
    OpenArgs => |s, out| out.list(&s.log).bytes(&s.wraps).put(&s.authority).raw(&s.lookup_name).bytes(&s.pointer);
    WrapsArgs => |s, out| out.bytes(&s.blob);
    PackIds => |s, out| out.list(&s.ids);
    PackGetArgs => |s, out| out.raw(&s.id).u64(s.start).u64(s.len);
    PackLinkArgs => |s, out| out.raw(&s.id).u64(s.len);
    PackSentArgs => |s, out| out.raw(&s.id).u64(s.len).u64(s.until);
    PackFetchArgs => |s, out| out.raw(&s.id);
    HeadPutArgs => |s, out| out.raw(&s.capsule).list(&s.rows).put(&s.checkpoint).bytes(&s.label);
    HeadGetArgs => |s, out| out.raw(&s.capsule);
}
