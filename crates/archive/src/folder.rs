// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A folder as a destination: a disk, or a folder another program copies
//! elsewhere. It cannot show whether a head is the newest.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use capsule_core::durable;

use crate::destination::{Destination, Found, Freshness, Head, Refused};
use crate::PackId;

/// `packs/<name>`, `heads/<capsule>/<number>.json`, and `<shelf>/<name>`:
/// small files the caller keeps beside the snapshots (who can open a
/// Capsule's backup, for one).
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
        if !named(capsule) {
            return Err(other("not a Capsule's name"));
        }
        Ok(self.root.join("heads").join(capsule))
    }

    /// Whether the folder is there: a disk that is not plugged in is not.
    pub fn reachable(&self) -> bool {
        self.root.is_dir()
    }

    /// The names of the Capsules with a snapshot here, in order.
    pub fn backups(&self) -> Result<Vec<String>, Refused> {
        let mut names = Vec::new();
        for entry in entries(&self.root.join("heads"))? {
            let name = entry.file_name();
            if let Some(name) = name.to_str().filter(|n| named(n)) {
                names.push(name.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Every snapshot of `capsule` here, newest first. A head file that
    /// cannot be read is left out.
    pub fn snapshots(&self, capsule: &str) -> Result<Vec<Head>, Refused> {
        let folder = self.heads(capsule)?;
        let mut heads: Vec<Head> = numbers(&folder)?
            .into_iter()
            .filter_map(|n| read_head(&folder, n).ok())
            .collect();
        heads.sort_by_key(|head| std::cmp::Reverse(head.number));
        Ok(heads)
    }

    /// The small file `name` kept on the shelf `shelf` beside the
    /// snapshots, if any.
    pub fn side(&self, shelf: &str, name: &str) -> Result<Option<Vec<u8>>, Refused> {
        let file = self.side_file(shelf, name)?;
        match std::fs::read(file) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(other(e)),
        }
    }

    /// Keeps `bytes` as the file `name` on the shelf `shelf`, in place of
    /// the last.
    pub fn put_side(&self, shelf: &str, name: &str, bytes: &[u8]) -> Result<(), Refused> {
        durable::write(&self.side_file(shelf, name)?, bytes).map_err(other)
    }

    fn side_file(&self, shelf: &str, name: &str) -> Result<PathBuf, Refused> {
        if !named(shelf) || !named(name) {
            return Err(other("not a name a folder keeps"));
        }
        Ok(self.root.join(shelf).join(name))
    }
}

/// A Capsule's name as a destination keeps it: 1 to 128 ASCII letters and
/// digits.
fn named(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// What is in `folder`; none when it is not there.
fn entries(folder: &Path) -> Result<Vec<std::fs::DirEntry>, Refused> {
    match std::fs::read_dir(folder) {
        Ok(entries) => entries.map(|e| e.map_err(other)).collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(other(e)),
    }
}

/// The numbers of the heads in a folder of heads.
fn numbers(folder: &Path) -> Result<Vec<u64>, Refused> {
    Ok(entries(folder)?
        .into_iter()
        .filter_map(|entry| {
            let name = entry.file_name();
            name.to_str()?.strip_suffix(".json")?.parse().ok()
        })
        .collect())
}

fn read_head(folder: &Path, number: u64) -> Result<Head, Refused> {
    let text = std::fs::read(folder.join(format!("{number}.json"))).map_err(other)?;
    let head: Head = serde_json::from_slice(&text).map_err(other)?;
    if head.number != number {
        return Err(other("a head has the wrong number"));
    }
    Ok(head)
}

/// The highest number in a folder of heads.
fn newest(folder: &Path) -> Result<Option<Head>, Refused> {
    match numbers(folder)?.into_iter().max() {
        Some(number) => read_head(folder, number).map(Some),
        None => Ok(None),
    }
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

    fn head_numbered(&self, capsule: &str, number: u64) -> Result<Option<Head>, Refused> {
        let folder = self.heads(capsule)?;
        match read_head(&folder, number) {
            Ok(head) => Ok(Some(head)),
            Err(_) if !folder.join(format!("{number}.json")).exists() => Ok(None),
            Err(e) => Err(e),
        }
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
