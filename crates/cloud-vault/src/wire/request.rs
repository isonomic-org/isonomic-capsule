// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A request: the header, with the signature over what it asks, then the
//! arguments, then the payload.

use crate::codec::Out;
use crate::keys::{digest, domain, Digest, Finder, Fingerprint, LeafName, PersonId, Signature};

/// The calls this client makes, by Vault's names for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    AccountFind,
    AccountGet,
    AccountOpen,
    WrapsPut,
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
    HeadPut,
    HeadGet,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Self::AccountFind => "account.find",
            Self::AccountGet => "account.get",
            Self::AccountOpen => "account.open",
            Self::WrapsPut => "wraps.put",
            Self::PackHas => "pack.has",
            Self::PackPut => "pack.put",
            Self::PackLink => "pack.link",
            Self::PackSent => "pack.sent",
            Self::PackGet => "pack.get",
            Self::PackFetch => "pack.fetch",
            Self::HeadPut => "head.put",
            Self::HeadGet => "head.get",
        }
    }

    /// Reads that need only the finder, or nothing at all.
    pub fn is_open(self) -> bool {
        matches!(self, Self::AccountFind | Self::AccountGet | Self::HeadGet)
    }
}

/// What a request's signature covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestFields {
    pub op: Op,
    pub person: PersonId,
    /// The signer: a device key, or the opening key's authority.
    pub key: Fingerprint,
    pub leaf: LeafName,
    /// The machine the request is for.
    pub machine: Fingerprint,
    /// Higher than the last this signer sent to this machine.
    pub counter: u64,
    pub body: Digest,
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRequest {
    pub fields: RequestFields,
    pub sig: Signature,
}

impl RequestFields {
    pub fn message(&self) -> Vec<u8> {
        let mut out = Out::new();
        out.u8(1).bytes(self.op.name().as_bytes()).put(&self.person);
        out.put(&self.key).put(&self.leaf).put(&self.machine);
        out.u64(self.counter).put(&self.body).u64(self.at);
        out.done()
    }
}

impl SignedRequest {
    pub(crate) fn write(&self, out: &mut Out) {
        out.raw(&self.fields.message()).put(&self.sig);
    }
}

/// The digest a request signs over its arguments and payload. The payload
/// goes in by its SHA-256, which is also a pack's name.
pub fn body_digest(args: &[u8], payload_sha256: &[u8; 32], payload_len: u64) -> Digest {
    let bytes = Out::new()
        .bytes(args)
        .u64(payload_len)
        .raw(payload_sha256)
        .done();
    digest(domain::OP_BODY, &bytes)
}

/// The header of a request.
#[derive(Debug)]
pub struct Header<'a> {
    pub op: Op,
    /// Absent for `account.find`.
    pub finder: Option<&'a Finder>,
    pub signed: Option<SignedRequest>,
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
        out.flag(self.signed.is_some());
        if let Some(signed) = &self.signed {
            signed.write(&mut out);
        }
        // No voucher: Vault takes none while it is free.
        out.flag(false);
        out.u32(self.args_len).u64(self.payload_len);
        out.done()
    }
}
