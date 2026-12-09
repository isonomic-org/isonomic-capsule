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
//!
//! One [`super::Person`] is made per Capsule root, at engine start, and
//! the engine's lock on its Capsule keeps a second engine off it, so
//! the finish in [`super::Person::new`] runs before any restore can start
//! and needs no kit lock. Every later finish (a read that finds no ID
//! known, an export, a restore) runs inside the kit's lock.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use crate::files::{hex, unhex};

/// The mark's name in `identity/`.
pub(super) const MARK: &str = "restoring";

/// What a mark says: the set-aside folder's name in `identity/`, the ID
/// the restore writes, whether every record is set aside (`whole`: only
/// then may the restore write), and the records it moves aside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mark {
    pub aside: OsString,
    pub id: String,
    pub whole: bool,
    pub records: Vec<OsString>,
}

impl Mark {
    fn to_text(&self) -> String {
        let whole = if self.whole { "yes" } else { "no" };
        let aside = hex(self.aside.as_bytes());
        let mut text = format!("aside {aside}\nid {}\nwhole {whole}\n", self.id);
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
        let whole = match lines.next()?.strip_prefix("whole ")? {
            "yes" => true,
            "no" => false,
            _ => return None,
        };
        let records = lines
            .map(|l| name(l.strip_prefix("record ")?))
            .collect::<Option<Vec<_>>>()?;
        let plain = |n: &OsString| {
            let b = n.as_bytes();
            !b.is_empty() && b != b"." && b != b".." && !b.contains(&b'/')
        };
        if !plain(&aside) || !records.iter().all(plain) {
            return None;
        }
        Some(Mark {
            aside,
            id,
            whole,
            records,
        })
    }
}

/// Write `mark` in `dir`, durably: before anything is moved, and again
/// once every record is set aside, or once what the restore wrote is gone.
pub(super) fn write(dir: &Path, mark: &Mark) -> io::Result<()> {
    crate::files::write_whole(&dir.join(MARK), mark.to_text().as_bytes())
}

/// The mark in `dir`, if there is one that reads.
pub(super) fn read(dir: &Path) -> io::Result<Option<Mark>> {
    let text = match std::fs::read_to_string(dir.join(MARK)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    Mark::from_text(&text).map(Some).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the mark of a restore can't be read",
        )
    })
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

/// Why a stopped restore could not be finished: `cause`, and the folder
/// that keeps what was set aside, if the mark could be read.
#[derive(Debug)]
pub(crate) struct Unfinished {
    pub cause: io::Error,
    pub aside: Option<std::path::PathBuf>,
}

/// A fixed point of putting back, for tests to stop at: a record the
/// restore wrote was removed, or a record set aside was moved back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Undo {
    Removed,
    MovedBack,
}

/// What [`put_back_named`] calls at each fixed point; an error stops it
/// there, as a stop of the engine would.
type At<'a> = &'a dyn Fn(Undo) -> io::Result<()>;

fn go_on(_: Undo) -> io::Result<()> {
    Ok(())
}

/// Finish a restore stopped part-way in the Capsule at `root`. An error
/// leaves the mark, so the next attempt finds the same.
pub(crate) fn finish(root: &Path) -> Result<Finished, Unfinished> {
    finish_at(root, &go_on)
}

fn finish_at(root: &Path, at: At) -> Result<Finished, Unfinished> {
    let dir = root.join("identity");
    let unknown = |cause| Unfinished { cause, aside: None };
    let Some(mark) = read(&dir).map_err(unknown)? else {
        return Ok(Finished::Nothing);
    };
    let failed = |cause| Unfinished {
        cause,
        aside: Some(dir.join(&mark.aside)),
    };
    // Only once the set-aside was whole may the restore have written. A
    // log that does not decode or verify, or is not a file, is not the
    // kit's ID written whole (that write is whole or not at all): the ID
    // is put back. Only a log that can't be read at all leaves the mark.
    let log = dir.join("person.log");
    let restored = match crate::files::read_log(&log) {
        _ if !mark.whole || !log.is_file() => false,
        Ok(Some(entries)) => id_core::log::Log::open(entries, &crate::directory::checks())
            .is_ok_and(|log| log.id().to_string() == mark.id),
        Ok(None) | Err(crate::files::FileError::Entry) => false,
        Err(crate::files::FileError::Io(e)) => return Err(failed(e)),
    };
    if restored {
        clear(&dir);
        return Ok(Finished::Restored(mark.id));
    }
    undo(&dir, &mark, at).map_err(failed)?;
    clear(&dir);
    Ok(Finished::PutBack)
}

/// Put back what `mark` set aside from `dir`. Run again after a stop
/// part-way, it finishes the same:
///
/// - The set-aside folder gone: nothing was moved, or all came back.
///   Nothing is touched.
/// - The set-aside whole: whatever is in `dir` now the restore wrote. It
///   is all removed first, the mark then says the set-aside is not whole,
///   and every record moves back.
/// - Not whole: the set-aside, or an earlier put back, stopped part-way,
///   and nothing more was written; the records still aside move back. A
///   record both in `dir` and aside can't be told apart, so nothing is
///   changed and this is an error.
pub(super) fn undo(dir: &Path, mark: &Mark, at: At) -> io::Result<()> {
    let from = dir.join(&mark.aside);
    let moved = match super::aside::records(&from) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    let moved: Vec<&OsStr> = moved
        .iter()
        .map(OsString::as_os_str)
        .filter(|n| mark.records.iter().any(|m| m == n))
        .collect();
    if mark.whole {
        for name in super::aside::records(dir)? {
            let path = dir.join(&name);
            if std::fs::symlink_metadata(&path)?.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
            at(Undo::Removed)?;
        }
        let part = Mark {
            whole: false,
            ..mark.clone()
        };
        write(dir, &part)?;
    } else if let Some(both) = moved.iter().find(|n| dir.join(n).exists()) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "{} is both in the ID's folder and set aside",
                both.to_string_lossy()
            ),
        ));
    }
    for name in moved {
        std::fs::rename(from.join(name), dir.join(name))?;
        at(Undo::MovedBack)?;
    }
    capsule_core::durable::sync_folder(dir)?;
    super::aside::remove_emptied(&from);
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
            whole: true,
            records: vec!["kit".into(), "logs".into(), "person.log".into()],
        };
        assert_eq!(Mark::from_text(&mark.to_text()), Some(mark));
        assert_eq!(
            Mark::from_text("aside 2f\nid x\nwhole no\n"),
            None,
            "a path"
        );
        assert_eq!(Mark::from_text("aside 61\nid x\nwhole maybe\n"), None);
        assert_eq!(Mark::from_text("id x\n"), None);
    }

    #[test]
    fn no_mark_is_nothing_to_finish() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(finish(dir.path()).unwrap(), Finished::Nothing);
    }

    #[test]
    fn a_mark_naming_no_plain_record_is_refused() {
        for bad in ["", ".", "..", "a/b"] {
            let mark = Mark {
                aside: "replaced-1".into(),
                id: "x".into(),
                whole: false,
                records: vec!["kit".into(), bad.into()],
            };
            assert_eq!(Mark::from_text(&mark.to_text()), None, "{bad:?}");
        }
    }

    /// Every file under `dir`, with its bytes.
    fn files(dir: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(at) = todo.pop() {
            for entry in std::fs::read_dir(&at).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    todo.push(path);
                } else {
                    let name = path.strip_prefix(dir).unwrap().to_path_buf();
                    out.push((name, std::fs::read(&path).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    /// This Capsule's own ID set aside whole, and a restore that wrote its
    /// key labels, a log of the directory and a record that does not
    /// decode. What the ID was is returned.
    fn stopped_after_writing(root: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        let dir = root.join("identity");
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::write(dir.join("person.log"), "the ID").unwrap();
        std::fs::write(dir.join("logs").join("a.log"), "a log").unwrap();
        std::fs::write(dir.join("kit"), "exported_at 1\n").unwrap();
        let before = files(&dir);
        let mut mark = Mark {
            aside: "replaced-1".into(),
            id: "did:iso:restored".into(),
            whole: false,
            records: super::super::aside::records(&dir).unwrap(),
        };
        write(&dir, &mark).unwrap();
        let aside = dir.join("replaced-1");
        std::fs::create_dir(&aside).unwrap();
        for name in &mark.records {
            std::fs::rename(dir.join(name), aside.join(name)).unwrap();
        }
        mark.whole = true;
        write(&dir, &mark).unwrap();
        std::fs::create_dir(dir.join("logs")).unwrap();
        std::fs::write(dir.join("logs").join("b.log"), "the kit's").unwrap();
        std::fs::write(dir.join("keys"), "generation 2\n").unwrap();
        std::fs::write(dir.join("person.log"), "not a log").unwrap();
        before
    }

    /// Putting back stopped after each of its steps, then run again,
    /// ends with the ID byte for byte as it was, and no mark.
    #[test]
    fn a_put_back_stopped_at_any_step_finishes_the_same_when_run_again() {
        let mut stop = 0;
        loop {
            let root = tempfile::tempdir().unwrap();
            let before = stopped_after_writing(root.path());
            let count = std::cell::Cell::new(0);
            let at = |_: Undo| {
                count.set(count.get() + 1);
                match count.get() > stop {
                    true => Err(io::Error::other("stopped")),
                    false => Ok(()),
                }
            };
            let first = finish_at(root.path(), &at);
            let dir = root.path().join("identity");
            if first.is_ok() {
                assert_eq!(files(&dir), before, "unstopped");
                break;
            }
            assert!(dir.join(MARK).exists(), "step {stop}: the mark stays");
            assert_eq!(finish(root.path()).unwrap(), Finished::PutBack);
            assert_eq!(files(&dir), before, "step {stop}");
            assert!(!dir.join("replaced-1").exists(), "step {stop}");
            stop += 1;
        }
        assert_eq!(stop, 6, "three removals and three moves back");
    }

    #[test]
    fn a_mark_whose_folder_is_gone_is_cleared_and_nothing_else_is_touched() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("identity");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("person.log"), "the ID").unwrap();
        std::fs::write(dir.join("other"), "kept").unwrap();
        let mark = Mark {
            aside: "replaced-1".into(),
            id: "did:iso:restored".into(),
            whole: true,
            records: vec!["person.log".into()],
        };
        write(&dir, &mark).unwrap();
        let before = files(&dir);
        assert_eq!(finish(root.path()).unwrap(), Finished::PutBack);
        let mut after = files(&dir);
        after.push((MARK.into(), mark.to_text().into_bytes()));
        after.sort();
        assert_eq!(after, before, "only the mark is gone");
    }

    #[test]
    fn a_record_both_in_place_and_aside_is_left_with_the_mark() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("identity");
        let aside = dir.join("replaced-1");
        std::fs::create_dir_all(&aside).unwrap();
        for at in [&dir, &aside] {
            std::fs::write(at.join("logs"), "one").unwrap();
        }
        std::fs::write(dir.join("person.log"), "the ID").unwrap();
        let mark = Mark {
            aside: "replaced-1".into(),
            id: "did:iso:restored".into(),
            whole: false,
            records: vec!["logs".into(), "person.log".into()],
        };
        write(&dir, &mark).unwrap();
        let before = files(&dir);
        let refused = finish(root.path()).unwrap_err();
        assert_eq!(refused.aside, Some(aside));
        assert_eq!(files(&dir), before, "nothing changed");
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
