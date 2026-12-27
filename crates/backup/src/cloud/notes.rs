// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The notes beside each Capsule's snapshots (the key's sealed copy), as
//! the account's wraps blob holds them: version 1, then each Capsule's name
//! and note, in Vault's encoding. Vault keeps the blob and never reads it.

use std::collections::BTreeMap;

use cloud_vault::codec::{In, Out};

const VERSION: u8 = 1;
/// Notes a blob holds: one for each of an account's Capsules.
const MOST: usize = 64;
const NAME: usize = 256;
const NOTE: usize = 4096;

pub(crate) type Notes = BTreeMap<String, Vec<u8>>;

/// The notes in `blob`. An empty blob, as an account starts, holds none.
pub(crate) fn read(blob: &[u8]) -> Result<Notes, String> {
    if blob.is_empty() {
        return Ok(Notes::new());
    }
    let damaged = |_| "the account's notes are damaged".to_owned();
    let mut from = In::new(blob);
    if from.u8().map_err(damaged)? != VERSION {
        return Err("the account's notes are from a newer version".into());
    }
    let count = usize::try_from(from.u32().map_err(damaged)?).unwrap_or(usize::MAX);
    if count > MOST {
        return Err("the account holds too many notes".into());
    }
    let mut notes = Notes::new();
    for _ in 0..count {
        let name = String::from_utf8(from.bytes(NAME).map_err(damaged)?)
            .map_err(|_| "a note's name is damaged")?;
        notes.insert(name, from.bytes(NOTE).map_err(damaged)?);
    }
    from.end().map_err(damaged)?;
    Ok(notes)
}

/// The blob for `notes`, or why it would not read back.
pub(crate) fn write(notes: &Notes) -> Result<Vec<u8>, String> {
    if notes.len() > MOST {
        return Err("the account holds too many notes".into());
    }
    if notes
        .iter()
        .any(|(name, note)| name.len() > NAME || note.len() > NOTE)
    {
        return Err("a note is too large for the account".into());
    }
    let mut out = Out::new();
    out.u8(VERSION).len(notes.len());
    for (name, note) in notes {
        out.bytes(name.as_bytes()).bytes(note);
    }
    Ok(out.done())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_read_back_and_an_empty_blob_holds_none() {
        assert!(read(&[]).unwrap().is_empty());
        let notes = Notes::from([("a".into(), vec![1, 2]), ("b".into(), vec![])]);
        assert_eq!(read(&write(&notes).unwrap()).unwrap(), notes);
        assert!(read(&[9]).is_err());
        let big = Notes::from([("a".into(), vec![0; NOTE + 1])]);
        assert!(write(&big).is_err());
    }
}
