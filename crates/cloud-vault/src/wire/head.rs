// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A Capsule's heads at Vault: a stream of rows chained by digest, one per
//! snapshot, and a device's signed checkpoint over the newest.

use id_core::{frame, PrincipalId, PublicKey, Signer};

use crate::codec::{In, Malformed, Out, Put, Take};
use crate::keys::{digest, domain, Digest};
use crate::log::{KeyLog, Tip};
use crate::wire::{limits, CapsuleId, PackId};

/// One row. Positions start at 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub seq: u64,
    pub prev: Digest,
    pub payload: Vec<u8>,
}

impl Row {
    pub fn digest(&self, stream: &CapsuleId) -> Digest {
        let bytes = Out::new().raw(stream).put(self).done();
        digest(domain::ROW, &bytes)
    }
}

/// Whether `rows` are the stream from its first row on, each after the one
/// before. Returns the newest position and digest.
pub fn chain(stream: &CapsuleId, rows: &[Row]) -> Option<(u64, Digest)> {
    let mut at = (0, Digest::default());
    for row in rows {
        if row.seq != at.0 + 1 || row.prev != at.1 {
            return None;
        }
        at = (row.seq, row.digest(stream));
    }
    Some(at)
}

/// A device's signature over a stream's newest row, by its key in the
/// account's key log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub person: PrincipalId,
    pub stream: CapsuleId,
    pub seq: u64,
    pub head: Digest,
    pub at: u64,
    pub key: PublicKey,
    pub sig: Vec<u8>,
}

/// The longest signature: P-256 and Ed25519 both take 64 bytes.
const MAX_SIGNATURE: usize = 64;

impl Checkpoint {
    fn message(&self) -> Vec<u8> {
        let mut out = Out::new();
        out.u8(1).put(&self.person).raw(&self.stream).u64(self.seq);
        out.put(&self.head).u64(self.at).put(&self.key);
        out.done()
    }

    pub fn sign(
        person: PrincipalId,
        stream: CapsuleId,
        (seq, head): (u64, Digest),
        at: u64,
        key: &dyn Signer,
    ) -> Result<Self, String> {
        let mut out = Self {
            person,
            stream,
            seq,
            head,
            at,
            key: key.public_key(),
            sig: Vec::new(),
        };
        out.sig = key
            .sign(&frame(domain::CHECKPOINT, &out.message()))
            .map_err(|e| e.to_string())?;
        Ok(out)
    }

    /// Whether a key of `log` signed it, for `log`'s person.
    pub fn holds(&self, log: &KeyLog) -> bool {
        self.person == log.state().id
            && log.has(&self.key)
            && self
                .key
                .verify(domain::CHECKPOINT, &self.message(), &self.sig)
                .is_ok()
    }
}

/// What a row says about one snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadRow {
    /// The engine's head as the engine wrote it (`archive::Head`'s JSON).
    /// Vault keeps it and never reads it.
    pub head: Vec<u8>,
    /// The pack the engine's head names as its list, said again for Vault.
    pub root: PackId,
    /// The newest key-log entry the device knew.
    pub tip: Tip,
    /// The digest of the wraps blob in force.
    pub wraps: Digest,
}

/// A head as Vault hands one back with a conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub row: Row,
    pub checkpoint: Checkpoint,
}

impl Put for Row {
    fn write(&self, out: &mut Out) {
        out.u64(self.seq).put(&self.prev).bytes(&self.payload);
    }
}

impl Take for Row {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            seq: from.u64()?,
            prev: from.get()?,
            payload: from.bytes(limits::ROW_BYTES)?,
        })
    }
}

impl Put for Checkpoint {
    fn write(&self, out: &mut Out) {
        out.raw(&self.message()).bytes(&self.sig);
    }
}

impl Take for Checkpoint {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        if from.u8()? != 1 {
            return Err(Malformed::BadValue);
        }
        Ok(Self {
            person: from.get()?,
            stream: from.array()?,
            seq: from.u64()?,
            head: from.get()?,
            at: from.u64()?,
            key: from.get()?,
            sig: from.bytes(MAX_SIGNATURE)?,
        })
    }
}

impl Put for HeadRow {
    fn write(&self, out: &mut Out) {
        out.u8(2)
            .bytes(&self.head)
            .raw(&self.root)
            .put(&self.tip)
            .put(&self.wraps);
    }
}

impl Take for HeadRow {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        if from.u8()? != 2 {
            return Err(Malformed::BadValue);
        }
        Ok(Self {
            head: from.bytes(limits::ENGINE_HEAD_BYTES)?,
            root: from.array()?,
            tip: from.get()?,
            wraps: from.get()?,
        })
    }
}

impl Put for Head {
    fn write(&self, out: &mut Out) {
        out.put(&self.row).put(&self.checkpoint);
    }
}

impl Take for Head {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            row: from.get()?,
            checkpoint: from.get()?,
        })
    }
}
