// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The mark a restore from a recovery kit leaves while this Capsule's own
//! ID is set aside (`identity/restoring`), so a restore stopped part-way is
//! finished at the next start, before anything reads the ID.
//!
//! The mark is written, durably, before the first record moves. It names
//! the set-aside folder, the ID the kit restores, and every record about to
//! be moved. It is removed once the restored ID is written, or once this
//! Capsule's own ID is back. At the next start, a mark still there means
//! the restore was stopped: if the kit's ID is written whole, it stays;
//! otherwise every record moved aside comes back, what the restore wrote
//! is removed, and the Capsule's own ID is as it was.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use crate::files::{hex, unhex};

/// The mark's name in `identity/`.
pub(super) const MARK: &str = "restoring";

/// What a mark says: the set-aside folder's name in `identity/`, the ID
/// the restore writes, and the records it moves aside.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Mark {
    pub aside: OsString,
    pub id: String,
    pub records: Vec<OsString>,
}

impl Mark {
    fn to_text(&self) -> String {
        let mut text = format!("aside {}\nid {}\n", hex(self.aside.as_bytes()), self.id);
        for name in &self.records {
            text.push_str(&format!("record {}\n", hex(name.as_bytes())));
        }
        text
    }

    fn from_text(text: &str) -> Option<Mark> {
        let name = |h: &str| unhex(h).map(OsString::from_vec);
        let mut lines = text.lines();
        let aside = name(lines.next()?.strip_prefix("aside ")?)?;
        let id = lines.next()?.strip_prefix("id ")?.to_string();
        let records = lines
            .map(|l| name(l.strip_prefix("record ")?))
            .collect::<Option<Vec<_>>>()?;
        if aside.is_empty() || aside.as_bytes().contains(&b'/') {
            return None;
        }
        Some(Mark { aside, id, records })
    }
}

/// Write `mark` in `dir`, durably, before anything is moved.
pub(super) fn write(dir: &Path, mark: &Mark) -> io::Result<()> {
    crate::files::write_whole(&dir.join(MARK), mark.to_text().as_bytes())
}

/// Remove the mark in `dir`: the restore is done, or undone. A mark left
/// behind is cleared at the next start, which finds the same.
pub(super) fn clear(dir: &Path) {
    let removed = match std::fs::remove_file(dir.join(MARK)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other.and_then(|()| capsule_core::durable::sync_folder(dir)),
    };
    if let Err(e) = removed {
        capsule_core::log::line(&format!(
            "identity: the mark of a finished restore was left in place ({e}); the next \
             start clears it"
        ));
    }
}

/// What finishing a stopped restore came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Finished {
    /// No restore was stopped.
    Nothing,
    /// The restored ID was written whole: it stays.
    Restored(String),
    /// This Capsule's own ID was put back.
    PutBack,
}

/// Finish a restore stopped part-way in the Capsule at `root`. An error
/// leaves the mark, so the next attempt finds the same.
pub(crate) fn finish(root: &Path) -> io::Result<Finished> {
    let dir = root.join("identity");
    let text = match std::fs::read_to_string(dir.join(MARK)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Finished::Nothing),
        other => other?,
    };
    let mark = Mark::from_text(&text).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the mark of a restore can't be read",
        )
    })?;
    let unreadable = |why: String| io::Error::new(io::ErrorKind::InvalidData, why);
    let written = match crate::files::read_log(&dir.join("person.log")) {
        Ok(None) => None,
        Ok(Some(entries)) => Some(
            id_core::log::Log::open(entries, &crate::directory::checks())
                .map_err(|e| unreadable(format!("{e:?}")))?,
        ),
        Err(e) => return Err(unreadable(e.to_string())),
    };
    if written.is_some_and(|log| log.id().to_string() == mark.id) {
        clear(&dir);
        return Ok(Finished::Restored(mark.id));
    }
    put_back_named(&dir, &dir.join(&mark.aside), &mark.records)?;
    clear(&dir);
    Ok(Finished::PutBack)
}

/// Put back what was set aside from `dir` into `from`, of `names`: a name
/// in `dir` that is not one of them, or whose record is in `from`, was
/// written by the restore and is removed; then each record in `from` comes
/// back. A name of `names` still in `dir` was never moved and stays. Run
/// again after an error part-way, it finishes the same.
pub(super) fn put_back_named(dir: &Path, from: &Path, names: &[OsString]) -> io::Result<()> {
    let moved = match super::aside::records(from) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        other => other?,
    };
    let moved: Vec<&OsStr> = moved
        .iter()
        .map(OsString::as_os_str)
        .filter(|n| names.iter().any(|m| m == n))
        .collect();
    for name in super::aside::records(dir)? {
        let never_moved = names.contains(&name) && !moved.contains(&name.as_os_str());
        if never_moved {
            continue;
        }
        let path = dir.join(&name);
        if std::fs::symlink_metadata(&path)?.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    for name in moved {
        std::fs::rename(from.join(name), dir.join(name))?;
    }
    capsule_core::durable::sync_folder(dir)?;
    if from.exists() {
        super::aside::remove_emptied(from);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_reads_back_as_written() {
        let mark = Mark {
            aside: "replaced-20270115T080000Z".into(),
            id: "did:isonomic:abc".into(),
            records: vec!["kit".into(), "logs".into(), "person.log".into()],
        };
        assert_eq!(Mark::from_text(&mark.to_text()), Some(mark));
        assert_eq!(Mark::from_text("aside 2f\nid x\n"), None, "a path");
        assert_eq!(Mark::from_text("id x\n"), None);
    }

    #[test]
    fn no_mark_is_nothing_to_finish() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(finish(dir.path()).unwrap(), Finished::Nothing);
    }

    #[test]
    fn a_mark_that_cannot_be_read_is_left_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let identity = dir.path().join("identity");
        std::fs::create_dir(&identity).unwrap();
        std::fs::write(identity.join(MARK), "not a mark").unwrap();
        assert!(finish(dir.path()).is_err());
        assert!(identity.join(MARK).exists());
    }
}
