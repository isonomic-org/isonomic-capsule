// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A folder as a destination: a disk, or a folder another program copies
//! elsewhere. It cannot show whether a head is the newest.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use capsule_core::durable;

use crate::destination::{Destination, Found, Freshness, Head, Refused};
use crate::PackId;

/// `packs/<name>`, and `heads/<capsule>/<number>.json`.
#[derive(Debug)]
pub struct Folder {
    root: PathBuf,
}

fn other(error: impl std::fmt::Display) -> Refused {
    Refused::Other(error.to_string())
}

impl Folder {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn pack(&self, id: PackId) -> PathBuf {
        self.root.join("packs").join(id.to_string())
    }

    fn heads(&self, capsule: &str) -> Result<PathBuf, Refused> {
        if capsule.is_empty() || !capsule.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(other("not a Capsule's name"));
        }
        Ok(self.root.join("heads").join(capsule))
    }
}

/// The highest number in a folder of heads.
fn newest(folder: &Path) -> Result<Option<Head>, Refused> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(other(e)),
    };
    let mut last: Option<u64> = None;
    for entry in entries {
        let name = entry.map_err(other)?.file_name();
        let number = name.to_str().and_then(|n| n.strip_suffix(".json"));
        last = last.max(number.and_then(|n| n.parse().ok()));
    }
    let Some(number) = last else { return Ok(None) };
    let text = std::fs::read(folder.join(format!("{number}.json"))).map_err(other)?;
    let head: Head = serde_json::from_slice(&text).map_err(other)?;
    if head.number != number {
        return Err(other("a head has the wrong number"));
    }
    Ok(Some(head))
}

impl Destination for Folder {
    fn has(&self, ids: &[PackId]) -> Result<Vec<bool>, Refused> {
        Ok(ids.iter().map(|id| self.pack(*id).is_file()).collect())
    }

    fn put_pack(&self, id: PackId, bytes: &[u8]) -> Result<(), Refused> {
        if PackId::of(bytes) != id {
            return Err(other("a pack does not have the name it was sent under"));
        }
        durable::write(&self.pack(id), bytes).map_err(other)
    }

    fn get_pack(&self, id: PackId) -> Result<Vec<u8>, Refused> {
        std::fs::read(self.pack(id)).map_err(|e| match e.kind() {
            ErrorKind::NotFound => Refused::Missing,
            _ => other(e),
        })
    }

    fn head(&self, capsule: &str) -> Result<Option<Found>, Refused> {
        let head = newest(&self.heads(capsule)?)?;
        Ok(head.map(|head| Found {
            head,
            freshness: Freshness::NotProved,
        }))
    }

    fn put_head(&self, capsule: &str, after: Option<&Head>, next: &Head) -> Result<(), Refused> {
        let folder = self.heads(capsule)?;
        let number = after.map_or(1, |head| head.number + 1);
        if newest(&folder)?.as_ref() != after || next.number != number {
            return Err(Refused::Conflict);
        }
        // Only one writer can make the file of a number.
        let text = serde_json::to_vec(next).map_err(other)?;
        let file = folder.join(format!("{number}.json"));
        durable::create_new(&file, &text).map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => Refused::Conflict,
            _ => other(e),
        })
    }
}
