// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Setting this Capsule's unused ID aside for a recovery kit's, and putting
//! it back when the restore does not finish. Neither ever deletes a record
//! of the ID: a move that fails part-way is undone, and what cannot be
//! undone stays in the folder it was moved to.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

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

/// The names in `dir` other than set-aside folders, sorted.
fn records(dir: &Path) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        if !name.to_string_lossy().starts_with("replaced-") {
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
fn remove_emptied(folder: &Path) {
    if let Err(e) = std::fs::remove_dir(folder) {
        capsule_core::log::line(&format!(
            "identity: the empty folder {} was left in place ({e})",
            folder.display()
        ));
    }
}

impl Person {
    /// Move this Capsule's identity records aside, whole, into
    /// `identity/replaced-<stamp>/`: never deleted. If a move fails, the
    /// records already moved are moved back before this returns.
    pub(crate) fn set_aside(&self, stamp: &str) -> Result<PathBuf, NotAside> {
        let dir = self.root.join("identity");
        let to = dir.join(format!("replaced-{stamp}"));
        let failed = |cause| NotAside {
            cause,
            back: None,
            to: to.clone(),
        };
        std::fs::create_dir_all(&to).map_err(failed)?;
        let names = records(&dir).map_err(failed)?;
        for (i, name) in names.iter().enumerate() {
            if let Err(cause) = std::fs::rename(dir.join(name), to.join(name)) {
                let back = move_back(&to, &dir, &names[..i]).err();
                if back.is_none() {
                    remove_emptied(&to);
                }
                return Err(NotAside {
                    cause,
                    back,
                    to: to.clone(),
                });
            }
        }
        *self.known.lock().unwrap_or_else(|p| p.into_inner()) = None;
        Ok(to)
    }

    /// Undo [`Self::set_aside`] after a restore that did not finish: what
    /// the restore wrote is removed, and the records in `from` come back,
    /// so this Capsule's own ID is as it was. On an error part-way, the
    /// records not yet moved back are still in `from`.
    pub(crate) fn put_back(&self, from: &Path) -> io::Result<()> {
        let dir = self.root.join("identity");
        for name in records(&dir)? {
            let path = dir.join(&name);
            if std::fs::symlink_metadata(&path)?.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        }
        move_back(from, &dir, &records(from)?)?;
        *self.known.lock().unwrap_or_else(|p| p.into_inner()) = None;
        remove_emptied(from);
        Ok(())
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
            | Self::Unreadable(c) => c.clone(),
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
        for name in ["person.log", "logs", "replaced-1", "kit"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        let names = records(dir.path()).unwrap();
        assert_eq!(names, ["kit", "logs", "person.log"]);
    }
}
