// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Setting a damaged registry aside so that a crash at any point leaves
//! something the next start finishes, never a registry with part of the
//! old one's rows that the engine would take as whole.
//!
//! 1. A mark, `registry-<stamp>.db.salvaging`, is written into
//!    `unreadable/` first, holding why the file failed its check.
//! 2. The files beside the database (`-wal`, `-shm`, `-journal`) are moved
//!    first, the database last, so a file that is still in place always
//!    has what it needs to be read, and both folders are synced.
//! 3. What can be read is copied into a work file beside `registry.db`,
//!    which is renamed into place only once it is whole.
//! 4. The mark is removed.
//!
//! At start, before the check, any mark left by a crash is finished from
//! where it stopped: the moves completed, the salvage done again from the
//! set-aside copy. Copies set aside by earlier builds carry no mark and are
//! left alone, since the engine has run on the registry made from them.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use capsule_core::durable;

use crate::check::{SetAside, BESIDE};
use crate::check_error::{doing, CheckError};
use crate::salvage::{salvage_at, Hook, Salvage, Step};

const MARK: &str = ".salvaging";

/// Begin setting `db` aside as `registry-<stamp>.db` because of `why`,
/// or `registry-<stamp>-<n>.db` when that name is taken.
pub(crate) fn begin(
    db: &Path,
    unreadable: &Path,
    stamp: &str,
    why: &str,
    at: Hook,
) -> Result<SetAside, CheckError> {
    let mut named = None;
    let marked = (|| {
        if let Ok(meta) = unreadable.metadata() {
            if !meta.is_dir() {
                return Err(std::io::Error::new(
                    ErrorKind::NotADirectory,
                    format!("{} is not a folder", unreadable.display()),
                ));
            }
        } else if unreadable.symlink_metadata().is_ok() {
            return Err(std::io::Error::new(
                ErrorKind::NotADirectory,
                format!("{} is a link to no folder", unreadable.display()),
            ));
        } else {
            std::fs::create_dir_all(unreadable)
                .map_err(|e| doing(format!("making {}", unreadable.display()), e))?;
            let parent = folder_of(unreadable);
            durable::sync_folder(parent)
                .map_err(|e| doing(format!("syncing {}", parent.display()), e))?;
        }
        let to = free_name(unreadable, stamp)?;
        named = Some(to.clone());
        let mark = mark_of(&to);
        durable::write(&mark, why.as_bytes())
            .map_err(|e| doing(format!("writing {}", mark.display()), e))?;
        at(Step::Marked)?;
        Ok(to)
    })();
    match (marked, named) {
        (Ok(to), _) => finish(db, unreadable, &to, why.to_string(), at)
            .map_err(|error| CheckError::Unfinished { copy: to, error }),
        // A mark on disk is a set-aside begun, whatever failed after it.
        (Err(error), Some(to)) if mark_of(&to).symlink_metadata().is_ok() => {
            Err(CheckError::Unfinished { copy: to, error })
        }
        (Err(error), _) => Err(CheckError::NotBegun {
            why: why.to_string(),
            folder: unreadable.to_path_buf(),
            error,
        }),
    }
}

/// The first name for a copy set aside at `stamp` that no copy or mark has:
/// two set-asides in one second never share one.
fn free_name(unreadable: &Path, stamp: &str) -> std::io::Result<PathBuf> {
    for n in 0..1000u32 {
        let name = match n {
            0 => format!("registry-{stamp}.db"),
            n => format!("registry-{stamp}-{n}.db"),
        };
        let to = unreadable.join(name);
        let taken = BESIDE
            .iter()
            .chain(&[MARK])
            .any(|suffix| with_suffix(&to, suffix).symlink_metadata().is_ok());
        if !taken {
            return Ok(to);
        }
    }
    Err(std::io::Error::other(format!(
        "no free name in {} for a registry set aside at {stamp}",
        unreadable.display()
    )))
}

/// The order set-asides were begun in: by stamp, then by the number a
/// second one in the same second has.
fn begun_order(copy: &str) -> (String, u32) {
    let rest = copy
        .strip_prefix("registry-")
        .and_then(|r| r.strip_suffix(".db"))
        .unwrap_or(copy);
    match rest.rsplit_once('-') {
        Some((stamp, n)) if n.parse::<u32>().is_ok() => (stamp.to_string(), n.parse().unwrap_or(0)),
        _ => (rest.to_string(), 0),
    }
}

/// Finish every set-aside a crash cut short, in the order they were begun;
/// the last one's account, or `None` when there was none.
pub(crate) fn resume(
    db: &Path,
    unreadable: &Path,
    at: Hook,
) -> Result<Option<SetAside>, CheckError> {
    let Ok(entries) = std::fs::read_dir(unreadable) else {
        return Ok(None);
    };
    let mut begun: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let copy = name.strip_suffix(MARK)?;
            (copy.starts_with("registry-") && copy.ends_with(".db")).then(|| copy.to_string())
        })
        .collect();
    begun.sort_by_key(|copy| begun_order(copy));
    let mut last = None;
    for copy in begun {
        let to = unreadable.join(copy);
        let mark = mark_of(&to);
        let finished = std::fs::read_to_string(&mark)
            .map_err(|e| doing(format!("reading {}", mark.display()), e))
            .and_then(|why| finish(db, unreadable, &to, why, at));
        match finished {
            Ok(set) => last = Some(set),
            Err(error) => return Err(CheckError::Unfinished { copy: to, error }),
        }
    }
    Ok(last)
}

fn sync(folder: &Path) -> std::io::Result<()> {
    durable::sync_folder(folder).map_err(|e| doing(format!("syncing {}", folder.display()), e))
}

fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
        .map_err(|e| doing(format!("moving {} to {}", from.display(), to.display()), e))
}

fn finish(
    db: &Path,
    unreadable: &Path,
    to: &Path,
    why: String,
    at: Hook,
) -> std::io::Result<SetAside> {
    let here = folder_of(db);
    // Once the database itself is aside, everything beside it went first.
    if !to.exists() {
        for suffix in ["-wal", "-shm", "-journal", ""] {
            let from = with_suffix(db, suffix);
            if from.exists() {
                rename(&from, &with_suffix(to, suffix))?;
                at(Step::Moved(suffix))?;
            }
        }
    }
    sync(unreadable)?;
    sync(here)?;
    at(Step::Aside)?;

    let work = with_suffix(db, ".salvage");
    remove_work(&work)?;
    let duplicate = unreadable.join(format!(
        ".salvage-{}",
        to.file_stem().unwrap_or_default().to_string_lossy()
    ));
    let salvage = match salvage_at(to, &work, &duplicate, at) {
        Ok(salvage) => {
            // Nothing readable makes no work file: the store starts anew.
            if work.exists() {
                at(Step::Salvaged)?;
                rename(&work, db)?;
            }
            salvage
        }
        // A full disk is not the copy's fault: the next start, with space
        // freed, copies it again.
        Err(error) if error.kind() == ErrorKind::StorageFull => {
            let _ = remove_work(&work);
            let what = format!("copying {} into {}", to.display(), work.display());
            return Err(doing(what, error));
        }
        Err(error) => {
            remove_work(&work)?;
            Salvage {
                failed: Some(error.to_string()),
                ..Salvage::default()
            }
        }
    };
    sync(here)?;
    at(Step::InPlace)?;
    let mark = mark_of(to);
    std::fs::remove_file(&mark).map_err(|e| doing(format!("removing {}", mark.display()), e))?;
    sync(unreadable)?;
    Ok(SetAside {
        to: to.to_path_buf(),
        why,
        salvage,
    })
}

/// A work file and the journal a cut-short copy into it left.
fn remove_work(work: &Path) -> std::io::Result<()> {
    for suffix in BESIDE {
        let file = with_suffix(work, suffix);
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                return Err(doing(format!("removing {}", file.display()), e))
            }
            _ => {}
        }
    }
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn mark_of(to: &Path) -> PathBuf {
    with_suffix(to, MARK)
}

fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_asides_are_finished_in_the_order_they_were_begun() {
        let mut names = vec![
            "registry-20261208T120001Z.db",
            "registry-20261208T120000Z-10.db",
            "registry-20261208T120000Z-2.db",
            "registry-20261208T120000Z.db",
        ];
        names.sort_by_key(|n| begun_order(n));
        assert_eq!(
            names,
            [
                "registry-20261208T120000Z.db",
                "registry-20261208T120000Z-2.db",
                "registry-20261208T120000Z-10.db",
                "registry-20261208T120001Z.db",
            ]
        );
    }

    #[test]
    fn a_link_to_no_folder_at_unreadable_is_not_followed_and_nothing_moves() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("registry.db");
        std::fs::write(&db, b"not a database").unwrap();
        let unreadable = dir.path().join("unreadable");
        std::os::unix::fs::symlink(dir.path().join("gone"), &unreadable).unwrap();
        let refused = begin(&db, &unreadable, "20261209T120000Z", "damaged", &|_| Ok(()))
            .expect_err("nothing is set aside through a link to no folder");
        let CheckError::NotBegun { folder, error, .. } = &refused else {
            panic!("{refused:?}");
        };
        assert_eq!(folder, &unreadable);
        assert_eq!(error.kind(), ErrorKind::NotADirectory);
        assert!(
            error.to_string().ends_with("is a link to no folder"),
            "{error}"
        );
        assert_eq!(std::fs::read(&db).unwrap(), b"not a database");
        assert!(
            !dir.path().join("gone").exists(),
            "the link's target is not made"
        );
    }
}
