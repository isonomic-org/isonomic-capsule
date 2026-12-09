// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a folder the engine moved holds, as its move noted it: one digest
//! of every entry, for telling whether it changed since, and, for a
//! folder of up to [`MAX_PATHS`] entries, the paths it held, for telling
//! what was added since. An undo the person confirmed may overwrite moves
//! what was added to the Trash before it moves the folder back.

use std::hash::{Hash as _, Hasher as _};
use std::sync::Arc;

use cap_std::fs::Dir;

use super::guard;
use super::walk::{open_dir, shown};

/// The most entries whose paths a move notes; past it, only the digest.
pub const MAX_PATHS: usize = 4_096;

/// What a moved folder held.
#[derive(Clone, Debug)]
pub struct Noted {
    /// Each entry's path, kind and file numbers, and for all but folders
    /// its time of writing and size.
    pub digest: [u8; 32],
    /// Each entry's path, as a sorted list of hashes; `None` past
    /// [`MAX_PATHS`] entries.
    pub paths: Option<Arc<[u64]>>,
}

/// Two notes agree when their digests do.
impl PartialEq for Noted {
    fn eq(&self, other: &Self) -> bool {
        self.digest == other.digest
    }
}

fn hashed(path: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

/// The names in `here`, sorted.
fn names(here: &Dir) -> Option<Vec<std::ffi::OsString>> {
    let names: Result<Vec<_>, _> = here
        .entries()
        .ok()?
        .map(|e| e.map(|e| e.file_name()))
        .collect();
    let mut names = names.ok()?;
    names.sort();
    Some(names)
}

/// What the folder `dir` holds, at every depth. Links are not followed.
/// `None` past [`guard::MAX_HELD`] entries or when a folder cannot be
/// read.
pub(super) fn contents(dir: &Dir) -> Option<Noted> {
    use cap_std::fs::MetadataExt as _;
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut paths = Vec::new();
    let mut todo = vec![(String::new(), dir.try_clone().ok()?)];
    let mut seen = 0usize;
    while let Some((path, here)) = todo.pop() {
        for name in names(&here)? {
            seen += 1;
            if seen > guard::MAX_HELD {
                return None;
            }
            let shown = shown(&name);
            let m = here.symlink_metadata(&name).ok()?;
            let full = format!("{path}/{shown}");
            let dir = m.is_dir();
            hash.update(full.as_bytes());
            hash.update([0, u8::from(dir), u8::from(m.file_type().is_symlink())]);
            hash.update(m.dev().to_le_bytes());
            hash.update(m.ino().to_le_bytes());
            if seen <= MAX_PATHS {
                paths.push(hashed(&full));
            }
            if dir {
                todo.push((full, open_dir(&here, &shown).ok()?));
            } else {
                hash.update(m.mtime().to_le_bytes());
                hash.update(m.mtime_nsec().to_le_bytes());
                hash.update(m.size().to_le_bytes());
            }
        }
    }
    paths.sort_unstable();
    let paths = (seen <= MAX_PATHS).then(|| Arc::from(paths));
    Some(Noted {
        digest: hash.finalize().into(),
        paths,
    })
}

/// What was added to the folder `dir` since `paths` was noted: each
/// topmost entry at a path it did not hold, with the folder it is in and
/// its path inside `dir`. `None` when a folder cannot be read or holds
/// more than [`guard::MAX_HELD`] entries.
pub(super) fn added(dir: &Dir, paths: &[u64]) -> Option<Vec<(Dir, String, String)>> {
    let mut found = Vec::new();
    let mut todo = vec![(String::new(), dir.try_clone().ok()?)];
    let mut seen = 0usize;
    while let Some((path, here)) = todo.pop() {
        for name in names(&here)? {
            seen += 1;
            if seen > guard::MAX_HELD {
                return None;
            }
            let shown = shown(&name);
            let full = format!("{path}/{shown}");
            if paths.binary_search(&hashed(&full)).is_err() {
                let inner = full.trim_start_matches('/').to_owned();
                found.push((here.try_clone().ok()?, shown, inner));
                continue;
            }
            let m = here.symlink_metadata(&name).ok()?;
            if m.is_dir() {
                todo.push((full, open_dir(&here, &shown).ok()?));
            }
        }
    }
    Some(found)
}
