// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key log a person's record at Vault is opened with: which devices
//! may sign, and which keys may sign the next entry. Vault's draft form,
//! until the identity library carries it.
//!
//! This client writes only a first entry, for its own computer, and reads
//! whole logs back to learn which keys signed a head ([`Log::read`]).

use std::collections::BTreeMap;

use crate::codec::{In, Malformed, Out, Put, Take};
use crate::keys::{digest, domain, Digest, Fingerprint, PersonId, SignKey, Signature, VerifyKey};

/// Entries a log may hold, and changes or commitments one entry may hold.
pub const MAX_ENTRIES: usize = 4096;
const MAX_LIST: usize = 256;

/// A device in the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub key: VerifyKey,
    /// What secrets for this device are sealed to.
    pub seal: [u8; 32],
    pub phone: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Add(Device),
    Remove(Fingerprint),
}

/// Who a key named for the next entry signs for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Device(Fingerprint),
    Recovery,
}

/// A key that may sign the next entry, named before it is ever used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commitment {
    pub key: Fingerprint,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryBody {
    pub seq: u64,
    pub prev: Digest,
    pub at: u64,
    pub nonce: [u8; 16],
    pub changes: Vec<Change>,
    pub next: Vec<Commitment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub body: EntryBody,
    pub signer: VerifyKey,
    pub sig: Signature,
}

/// The newest entry: its position and digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Tip {
    pub seq: u64,
    pub digest: Digest,
}

impl Entry {
    pub fn sign(body: EntryBody, key: &SignKey) -> Self {
        let sig = key.sign(domain::ENTRY, &body.to_bytes());
        Self {
            body,
            signer: key.public(),
            sig,
        }
    }

    pub fn digest(&self) -> Digest {
        let bytes = Out::new().put(&self.body).put(&self.signer).done();
        digest(domain::ENTRY, &bytes)
    }

    fn holds(&self) -> bool {
        self.signer
            .verifies(domain::ENTRY, &self.body.to_bytes(), &self.sig)
    }
}

/// What a log says, read whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Log {
    pub person: PersonId,
    pub tip: Tip,
    /// Every device the log ever added, current or removed since: a head
    /// signed by one that was removed is still good history.
    pub devices: BTreeMap<Fingerprint, Device>,
}

/// Why a log could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadLog {
    Empty,
    Broken,
}

impl Log {
    /// Checks each entry follows the last, is signed by a key the last one
    /// named (the first by a device it adds), and that the signature holds.
    pub fn read(entries: &[Entry]) -> Result<Self, BadLog> {
        let first = entries.first().ok_or(BadLog::Empty)?;
        let mut devices = BTreeMap::new();
        let mut next: &[Commitment] = &[];
        let mut tip = Tip::default();
        for (i, entry) in entries.iter().enumerate() {
            let body = &entry.body;
            let signer = entry.signer.fingerprint();
            let follows = body.seq == i as u64 && body.prev == tip.digest;
            let allowed = match i {
                0 => body
                    .changes
                    .iter()
                    .any(|c| matches!(c, Change::Add(d) if d.key.fingerprint() == signer)),
                _ => next.iter().any(|c| c.key == signer),
            };
            if !follows || !allowed || !entry.holds() {
                return Err(BadLog::Broken);
            }
            for change in &body.changes {
                if let Change::Add(device) = change {
                    devices.insert(device.key.fingerprint(), *device);
                }
            }
            next = &body.next;
            tip = Tip {
                seq: body.seq,
                digest: entry.digest(),
            };
        }
        Ok(Self {
            person: PersonId(first.digest().0),
            tip,
            devices,
        })
    }
}

impl Put for Device {
    fn write(&self, out: &mut Out) {
        out.put(&self.key).raw(&self.seal).flag(self.phone);
    }
}

impl Take for Device {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            key: from.get()?,
            seal: from.array()?,
            phone: from.flag()?,
        })
    }
}

impl Put for Change {
    fn write(&self, out: &mut Out) {
        match self {
            Self::Add(d) => out.u8(1).put(d),
            Self::Remove(f) => out.u8(2).put(f),
        };
    }
}

impl Take for Change {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        match from.u8()? {
            1 => Ok(Self::Add(from.get()?)),
            2 => Ok(Self::Remove(from.get()?)),
            _ => Err(Malformed::BadValue),
        }
    }
}

impl Put for Commitment {
    fn write(&self, out: &mut Out) {
        out.put(&self.key);
        match self.role {
            Role::Device(d) => out.u8(1).put(&d),
            Role::Recovery => out.u8(2),
        };
    }
}

impl Take for Commitment {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        let key = from.get()?;
        let role = match from.u8()? {
            1 => Role::Device(from.get()?),
            2 => Role::Recovery,
            _ => return Err(Malformed::BadValue),
        };
        Ok(Self { key, role })
    }
}

impl Put for EntryBody {
    fn write(&self, out: &mut Out) {
        out.u8(1).u64(self.seq).put(&self.prev).u64(self.at);
        out.raw(&self.nonce).list(&self.changes).list(&self.next);
    }
}

impl Take for EntryBody {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        if from.u8()? != 1 {
            return Err(Malformed::BadValue);
        }
        Ok(Self {
            seq: from.u64()?,
            prev: from.get()?,
            at: from.u64()?,
            nonce: from.array()?,
            changes: from.list(MAX_LIST)?,
            next: from.list(MAX_LIST)?,
        })
    }
}

impl Put for Entry {
    fn write(&self, out: &mut Out) {
        out.put(&self.body).put(&self.signer).put(&self.sig);
    }
}

impl Take for Entry {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            body: from.get()?,
            signer: from.get()?,
            sig: from.get()?,
        })
    }
}

impl Put for Tip {
    fn write(&self, out: &mut Out) {
        out.u64(self.seq).put(&self.digest);
    }
}

impl Take for Tip {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            seq: from.u64()?,
            digest: from.get()?,
        })
    }
}
