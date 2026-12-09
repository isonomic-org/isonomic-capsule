// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Setting this Capsule's unused ID aside for a recovery kit's, and putting
//! it back when the restore does not finish. Neither ever deletes a record
//! of the ID: a move that fails part-way is undone, and what cannot be
//! undone stays in the folder it was moved to. A mark written before the
//! first move ([`super::restoring`]) lets the next start finish a restore
//! stopped part-way.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::restoring::{self, Mark};
use super::{IdentityError, Person};

/// Why this Capsule's ID was not set aside: `cause`, and, if the records
/// already moved could not all be moved back, why (`back`); they are then
/// in `to`.
#[derive(Debug)]
pub(crate) struct NotAside {
    pub cause: io::Error,
    pub back: Option<io::Error>,
    pub to: PathBuf,
}

/// The names in `dir` other than set-aside folders and a restore's mark,
/// sorted.
pub(super) fn records(dir: &Path) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        if !name.to_string_lossy().starts_with("replaced-") && name != restoring::MARK {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Move each of `names` from `from` back into `dir`.
fn move_back(from: &Path, dir: &Path, names: &[OsString]) -> io::Result<()> {
    for name in names {
        std::fs::rename(from.join(name), dir.join(name))?;
    }
    Ok(())
}

/// Remove `folder` once it is empty. Its records are back by then, so a
/// failure here changes nothing the person relies on: it is logged only.
pub(super) fn remove_emptied(folder: &Path) {
    if let Err(e) = std::fs::remove_dir(folder) {
        capsule_core::log::line(&format!(
            "identity: the empty folder {} was left in place ({e})",
            folder.display()
        ));
    }
}

impl Person {
    /// Move this Capsule's identity records aside, whole, into
    /// `identity/replaced-<stamp>/`, for the ID `id` a recovery kit
    /// restores: never deleted. A mark naming them is written first, and
    /// stays until the restore is written or undone. If a move fails, the
    /// records already moved are moved back before this returns.
    pub(crate) fn set_aside(&self, stamp: &str, id: &str) -> Result<PathBuf, NotAside> {
        let dir = self.root.join("identity");
        let folder = format!("replaced-{stamp}");
        let to = dir.join(&folder);
        let failed = |cause| NotAside {
            cause,
            back: None,
            to: to.clone(),
        };
        // A mark of an earlier restore is finished first (`finish`), never
        // written over: it names where that restore's records are.
        if dir.join(restoring::MARK).exists() {
            return Err(failed(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "an earlier restore is not finished",
            )));
        }
        let names = records(&dir).map_err(failed)?;
        let mut mark = Mark {
            aside: folder.into(),
            id: id.to_string(),
            whole: false,
            records: names.clone(),
        };
        restoring::write(&dir, &mark).map_err(failed)?;
        self.at(crate::kit::KitStep::Marked);
        if let Err(cause) = std::fs::create_dir_all(&to) {
            restoring::clear(&dir);
            return Err(failed(cause));
        }
        for (i, name) in names.iter().enumerate() {
            if let Err(cause) = std::fs::rename(dir.join(name), to.join(name)) {
                let back = move_back(&to, &dir, &names[..i]).err();
                if back.is_none() {
                    remove_emptied(&to);
                    restoring::clear(&dir);
                }
                return Err(NotAside {
                    cause,
                    back,
                    to: to.clone(),
                });
            }
            if i == 0 {
                self.at(crate::kit::KitStep::MovedOne);
            }
        }
        // Every record is aside, on disk; then the mark says so, and only
        // then may the restore write.
        mark.whole = true;
        let synced = capsule_core::durable::sync_folder(&to)
            .and_then(|()| capsule_core::durable::sync_folder(&dir))
            .and_then(|()| restoring::write(&dir, &mark));
        if let Err(cause) = synced {
            let back = move_back(&to, &dir, &names).err();
            if back.is_none() {
                remove_emptied(&to);
                restoring::clear(&dir);
            }
            return Err(NotAside { cause, back, to });
        }
        *self.known.lock().unwrap_or_else(|p| p.into_inner()) = None;
        Ok(to)
    }

    /// Undo [`Self::set_aside`] after a restore that did not finish: what
    /// the restore wrote is removed, and the records in `from` come back,
    /// so this Capsule's own ID is as it was, and the mark is cleared. On
    /// an error part-way, the records not yet moved back are still in
    /// `from`, and the mark stays for the next start to finish.
    pub(crate) fn put_back(&self, from: &Path) -> io::Result<()> {
        let dir = self.root.join("identity");
        let mark = restoring::read(&dir)?
            .filter(|m| m.whole && dir.join(&m.aside) == from)
            .ok_or_else(|| io::Error::other("the restore's mark is not as it was written"))?;
        restoring::undo(&dir, &mark, &|_| Ok(()))?;
        *self.known.lock().unwrap_or_else(|p| p.into_inner()) = None;
        restoring::clear(&dir);
        Ok(())
    }

    /// The restore has written the ID: the mark is no longer needed.
    pub(crate) fn unmark(&self) {
        restoring::clear(&self.root.join("identity"));
    }

    /// Finish a restore stopped part-way, if its mark is left: called
    /// inside the kit's lock, where no restore is running.
    pub(crate) fn finish_stopped(&self) -> Result<(), IdentityError> {
        match restoring::finish(&self.root) {
            Ok(done) => {
                log_finished(&done);
                if done != restoring::Finished::Nothing {
                    *self.known.lock().unwrap_or_else(|p| p.into_inner()) = None;
                }
                Ok(())
            }
            Err(e) => Err(IdentityError::Unfinished {
                cause: e.cause.to_string(),
                aside: e
                    .aside
                    .unwrap_or_else(|| self.root.join("identity"))
                    .display()
                    .to_string(),
            }),
        }
    }

    /// Whether a restore's mark is in place now.
    pub(crate) fn marked(&self) -> bool {
        self.root.join("identity").join(restoring::MARK).exists()
    }
}

/// Log what finishing a stopped restore did.
pub(super) fn log_finished(done: &restoring::Finished) {
    match done {
        restoring::Finished::Nothing => {}
        restoring::Finished::Restored(id) => capsule_core::log::line(&format!(
            "identity: a restore of {id} stopped after its ID was written; it stays"
        )),
        restoring::Finished::PutBack => capsule_core::log::line(
            "identity: a restore from a recovery kit was stopped part-way; this Mac's own ID \
             is back",
        ),
    }
}

impl IdentityError {
    /// What went wrong, without the sentence around it: for a message that
    /// says what happened next in its own words.
    pub(crate) fn cause(&self) -> String {
        match self {
            Self::Unavailable(c)
            | Self::KeyStore(c)
            | Self::NoSigningKey(c)
            | Self::Save(c)
            | Self::Unreadable(c)
            | Self::Unfinished { cause: c, .. } => c.clone(),
            Self::SchemaTaken(_) => self.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cause_is_without_its_sentence() {
        let e = IdentityError::Save("the disk is full".into());
        assert_eq!(e.cause(), "the disk is full");
        assert!(e.to_string().contains("Nothing was made"));
    }

    #[test]
    fn records_leave_set_aside_folders_out_in_order() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["person.log", "logs", "replaced-1", "kit", "restoring"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        let names = records(dir.path()).unwrap();
        assert_eq!(names, ["kit", "logs", "person.log"]);
    }
}
