// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A request: the header, with the library's signed request over what it
//! asks (`id_core::backup::Request`), then the arguments, then the payload.

use id_core::Signed;

use crate::codec::Out;
use crate::keys::Finder;

pub use id_core::backup::body_digest;

/// The calls this client makes, by Vault's names for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    AccountFind,
    AccountGet,
    AccountOpen,
    /// Key-log entries for the account's log.
    LogPut,
    WrapsPut,
    /// Back to an earlier position: the backup-auth key's alone.
    AccountUndo,
    PackHas,
    PackPut,
    /// A link to send one pack straight to storage, for a pack bigger than
    /// a request may carry.
    PackLink,
    /// The pack sent by link is there: Vault checks it and adds it.
    PackSent,
    PackGet,
    /// A pack whole: its bytes when a reply may carry them, a link to read
    /// it straight from storage when not.
    PackFetch,
    /// Packs or a Capsule gone at once: the backup-auth key's alone.
    Purge,
    HeadPut,
    HeadGet,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Self::AccountFind => "account.find",
            Self::AccountGet => "account.get",
            Self::AccountOpen => "account.open",
            Self::LogPut => "log.put",
            Self::WrapsPut => "wraps.put",
            Self::AccountUndo => "account.undo",
            Self::PackHas => "pack.has",
            Self::PackPut => "pack.put",
            Self::PackLink => "pack.link",
            Self::PackSent => "pack.sent",
            Self::PackGet => "pack.get",
            Self::PackFetch => "pack.fetch",
            Self::Purge => "purge",
            Self::HeadPut => "head.put",
            Self::HeadGet => "head.get",
        }
    }

    /// The name a signed request gives it: `-` for `.`, as the library
    /// takes only `a` to `z` and `-`.
    pub fn signed_name(self) -> String {
        self.name().replace('.', "-")
    }

    /// Reads that go unsigned: a restore makes them before it has a key.
    pub fn is_open(self) -> bool {
        matches!(self, Self::AccountFind | Self::AccountGet | Self::HeadGet)
    }

    /// Whether sending it again, signed afresh, after Vault answered that
    /// another write came at the same moment, asks the same. Not so for a
    /// wraps list, which follows the one it was written after.
    pub fn retried_when_contended(self) -> bool {
        self != Self::WrapsPut
    }
}

/// The header of a request.
#[derive(Debug)]
pub struct Header<'a> {
    pub op: Op,
    /// Absent for `account.find`.
    pub finder: Option<&'a Finder>,
    /// The signed request, absent for an open read.
    pub signed: Option<Signed>,
    pub args_len: u32,
    pub payload_len: u64,
}

impl Header<'_> {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Out::new();
        out.u8(1).bytes(self.op.name().as_bytes());
        out.flag(self.finder.is_some());
        if let Some(finder) = self.finder {
            out.raw(finder.expose());
        }
        out.maybe(self.signed.as_ref());
        // No voucher: Vault takes none while it is free.
        out.flag(false);
        out.u32(self.args_len).u64(self.payload_len);
        out.done()
    }
}
