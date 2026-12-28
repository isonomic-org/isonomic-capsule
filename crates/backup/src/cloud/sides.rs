// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The small files beside the snapshots (each Capsule's list of wraps,
//! each computer's opening key), as the account's wraps blob holds them:
//! version 2, then each file's shelf and name (`shelf/name`) and bytes, in
//! Vault's encoding. Version 1 held the recovery kit's notes, which are no
//! longer read: a blob of them reads as none.

use std::collections::BTreeMap;

use cloud_vault::codec::{In, Out};

const VERSION: u8 = 2;
/// The kit's notes, no longer read.
const NOTES: u8 = 1;
/// Files a blob holds: a list for each of an account's Capsules and a key
/// for each of its computers.
const MOST: usize = 256;
const NAME: usize = 256;
const FILE: usize = 16 * 1024;

pub(crate) type Sides = BTreeMap<String, Vec<u8>>;

/// The name a file goes under in the blob.
pub(crate) fn name(shelf: &str, name: &str) -> String {
    format!("{shelf}/{name}")
}

/// The files in `blob`. An empty blob, as an account starts, holds none.
pub(crate) fn read(blob: &[u8]) -> Result<Sides, String> {
    if blob.is_empty() {
        return Ok(Sides::new());
    }
    let damaged = |_| "the account's files beside its backups are damaged".to_owned();
    let mut from = In::new(blob);
    match from.u8().map_err(damaged)? {
        VERSION => {}
        NOTES => return Ok(Sides::new()),
        _ => return Err("the account's files beside its backups are from a newer version".into()),
    }
    let count = usize::try_from(from.u32().map_err(damaged)?).unwrap_or(usize::MAX);
    if count > MOST {
        return Err("the account holds too many files beside its backups".into());
    }
    let mut sides = Sides::new();
    for _ in 0..count {
        let name = String::from_utf8(from.bytes(NAME).map_err(damaged)?)
            .map_err(|_| "a file's name is damaged")?;
        sides.insert(name, from.bytes(FILE).map_err(damaged)?);
    }
    from.end().map_err(damaged)?;
    Ok(sides)
}

/// The blob for `sides`, or why it would not read back.
pub(crate) fn write(sides: &Sides) -> Result<Vec<u8>, String> {
    if sides.len() > MOST {
        return Err("the account holds too many files beside its backups".into());
    }
    if sides
        .iter()
        .any(|(name, file)| name.len() > NAME || file.len() > FILE)
    {
        return Err("a file is too large to keep beside the account's backups".into());
    }
    let mut out = Out::new();
    out.u8(VERSION).len(sides.len());
    for (name, file) in sides {
        out.bytes(name.as_bytes()).bytes(file);
    }
    Ok(out.done())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_read_back_and_an_empty_blob_or_the_kits_notes_hold_none() {
        assert!(read(&[]).unwrap().is_empty());
        let sides = Sides::from([
            (name("wraps", "a"), vec![1, 2]),
            (name("computers", "b"), vec![]),
        ]);
        assert_eq!(read(&write(&sides).unwrap()).unwrap(), sides);
        assert!(read(&[9]).is_err());
        assert!(read(&[NOTES, 0, 0, 0, 1]).unwrap().is_empty());
        let big = Sides::from([("a".into(), vec![0; FILE + 1])]);
        assert!(write(&big).is_err());
    }
}
