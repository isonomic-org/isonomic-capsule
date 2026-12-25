// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where snapshots go. A destination stores packs by name and one head for
//! each Capsule, and can read neither. Signing requests, proving that a
//! head is new and paying are its own matter, behind this interface.

use serde::{Deserialize, Serialize};

use crate::PackId;

/// The newest snapshot of a Capsule: the only thing that changes at a
/// destination.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    /// 1 for the first snapshot, and one more for each.
    pub number: u64,
    /// The pack with the list of files.
    pub root: PackId,
    /// The number of the key it is sealed with.
    pub epoch: u32,
    /// Bytes at the destination that it needs.
    pub bytes: u64,
    pub at: u64,
}

/// What the destination could show about a head's age.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Nothing. It may be an old one.
    NotProved,
    /// It was the newest at this time, in Unix seconds.
    AsOf(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub head: Head,
    pub freshness: Freshness,
}

/// Why a destination did not do as asked.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    /// The head is not the one the caller took it to be.
    #[error("another snapshot came first")]
    Conflict,
    #[error("a pack is missing")]
    Missing,
    #[error("{0}")]
    Other(String),
}

pub trait Destination {
    /// Which of `ids` it holds, in order. At most [`MOST_ASKED`] at once.
    fn has(&self, ids: &[PackId]) -> Result<Vec<bool>, Refused>;
    /// Stores a pack. Storing it again changes nothing. Once this returns,
    /// the pack stays through a crash.
    fn put_pack(&self, id: PackId, bytes: &[u8]) -> Result<(), Refused>;
    /// The whole pack.
    fn get_pack(&self, id: PackId) -> Result<Vec<u8>, Refused>;
    /// The newest head of the Capsule named `capsule`, checked as well as
    /// this destination can.
    fn head(&self, capsule: &str) -> Result<Option<Found>, Refused>;
    /// Makes `next` the newest head, only if `after` is the newest now.
    fn put_head(&self, capsule: &str, after: Option<&Head>, next: &Head) -> Result<(), Refused>;

    /// The head numbered `number` of the Capsule named `capsule`, for a
    /// restore of an older snapshot. One that only keeps the newest finds
    /// that one alone.
    fn head_numbered(&self, capsule: &str, number: u64) -> Result<Option<Head>, Refused> {
        let newest = self.head(capsule)?.map(|found| found.head);
        Ok(newest.filter(|head| head.number == number))
    }
}

/// Names in one [`Destination::has`].
pub const MOST_ASKED: usize = 4096;
