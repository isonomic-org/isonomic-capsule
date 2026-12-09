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

use std::path::{Path, PathBuf};

use capsule_core::durable;

use crate::check::{SetAside, BESIDE};
use crate::salvage::{salvage_at, Salvage, Step};

const MARK: &str = ".salvaging";

/// Begin setting `db` aside as `registry-<stamp>.db` because of `why`.
pub(crate) fn begin(
    db: &Path,
    unreadable: &Path,
    stamp: &str,
    why: &str,
    at: &dyn Fn(Step),
) -> std::io::Result<SetAside> {
    if !unreadable.exists() {
        std::fs::create_dir_all(unreadable)?;
        durable::sync_folder(folder_of(unreadable))?;
    }
    let to = unreadable.join(format!("registry-{stamp}.db"));
    durable::write(&mark_of(&to), why.as_bytes())?;
    at(Step::Marked);
    finish(db, unreadable, to, why.to_string(), at)
}

/// Finish every set-aside a crash cut short, oldest first; the last one's
/// account, or `None` when there was none.
pub(crate) fn resume(
    db: &Path,
    unreadable: &Path,
    at: &dyn Fn(Step),
) -> std::io::Result<Option<SetAside>> {
    let Ok(entries) = std::fs::read_dir(unreadable) else {
        return Ok(None);
    };
    let mut begun: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let copy = name.strip_suffix(MARK)?;
            (copy.starts_with("registry-") && copy.ends_with(".db")).then(|| unreadable.join(copy))
        })
        .collect();
    begun.sort();
    let mut last = None;
    for to in begun {
        let why = std::fs::read_to_string(mark_of(&to))?;
        last = Some(finish(db, unreadable, to, why, at)?);
    }
    Ok(last)
}

fn finish(
    db: &Path,
    unreadable: &Path,
    to: PathBuf,
    why: String,
    at: &dyn Fn(Step),
) -> std::io::Result<SetAside> {
    let here = folder_of(db);
    // Once the database itself is aside, everything beside it went first.
    if !to.exists() {
        for suffix in ["-wal", "-shm", "-journal", ""] {
            let from = with_suffix(db, suffix);
            if from.exists() {
                std::fs::rename(&from, with_suffix(&to, suffix))?;
                at(Step::Moved(suffix));
            }
        }
    }
    durable::sync_folder(unreadable)?;
    durable::sync_folder(here)?;
    at(Step::Aside);

    let work = with_suffix(db, ".salvage");
    remove_work(&work)?;
    let duplicate = unreadable.join(format!(
        ".salvage-{}",
        to.file_stem().unwrap_or_default().to_string_lossy()
    ));
    let salvage = match salvage_at(&to, &work, &duplicate, at) {
        Ok(salvage) => {
            // Nothing readable makes no work file: the store starts anew.
            if work.exists() {
                at(Step::Salvaged);
                std::fs::rename(&work, db)?;
            }
            salvage
        }
        Err(error) => {
            remove_work(&work)?;
            Salvage {
                failed: Some(error.to_string()),
                ..Salvage::default()
            }
        }
    };
    durable::sync_folder(here)?;
    at(Step::InPlace);
    std::fs::remove_file(mark_of(&to))?;
    durable::sync_folder(unreadable)?;
    Ok(SetAside { to, why, salvage })
}

/// A work file and the journal a cut-short copy into it left.
fn remove_work(work: &Path) -> std::io::Result<()> {
    for suffix in BESIDE {
        match std::fs::remove_file(with_suffix(work, suffix)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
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
