// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Moves inside one linked folder, and moves to the system Trash. Both
//! are the system's no-replace rename from the held folder the item is in:
//! a destination that appears after it was looked at is never replaced,
//! and the item moved is the one that was checked. A folder is moved only
//! if it holds no protected place.

use cap_std::fs::Dir;
use harness_core::kits::files_errors as code;
use harness_toolkit::files::{ChangeId, FsError, FsResult, Place};

use super::change::{changed, failed, protected, Folder};
use super::guard::{self, Held};
use super::journal::{Change, Did, Left};
use super::sys::{self, id_at, Id};
use super::walk::open_dir;
use super::{EngineFiles, Step};

fn under(path: &str, root: &str) -> bool {
    path == root || path.starts_with(&format!("{root}/"))
}

/// Refused if `name` in `dir`, a folder (`id`), holds a protected place
/// or more than can be checked.
pub(super) fn holds_none(dir: &Dir, name: &str, id: &Id, at: &Place) -> FsResult<()> {
    if !id.dir || id.link {
        return Ok(());
    }
    let held = open_dir(dir, name).map_err(|_| changed(at))?;
    match guard::holds_protected(&held) {
        Ok(()) => Ok(()),
        Err(Held::Protected) => Err(FsError::new(
            code::PROTECTED,
            format!("{} holds a protected place.", at.logical()),
        )),
        Err(Held::TooMany) => Err(FsError::new(
            code::TOO_LARGE,
            format!(
                "{} holds more than {} entries; it is not moved.",
                at.logical(),
                guard::MAX_HELD
            ),
        )),
    }
}

/// What the folder `dir` holds, at every depth, as one digest: each
/// entry's path, kind and file numbers, and for all but folders its time
/// of writing and size. Links are not followed. `None` past
/// [`guard::MAX_HELD`] entries or when a folder cannot be read.
pub(super) fn contents(dir: &Dir) -> Option<[u8; 32]> {
    use cap_std::fs::MetadataExt as _;
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut todo = vec![(String::new(), dir.try_clone().ok()?)];
    let mut seen = 0usize;
    while let Some((path, here)) = todo.pop() {
        let mut names: Vec<_> = here
            .entries()
            .ok()?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<Result<_, _>>()
            .ok()?;
        names.sort();
        for name in names {
            seen += 1;
            if seen > guard::MAX_HELD {
                return None;
            }
            let shown = super::walk::shown(&name);
            let m = here.symlink_metadata(&name).ok()?;
            let full = format!("{path}/{shown}");
            let dir = m.is_dir();
            hash.update(full.as_bytes());
            hash.update([0, u8::from(dir), u8::from(m.file_type().is_symlink())]);
            hash.update(m.dev().to_le_bytes());
            hash.update(m.ino().to_le_bytes());
            if dir {
                todo.push((full, open_dir(&here, &shown).ok()?));
            } else {
                hash.update(m.mtime().to_le_bytes());
                hash.update(m.mtime_nsec().to_le_bytes());
                hash.update(m.size().to_le_bytes());
            }
        }
    }
    Some(hash.finalize().into())
}

impl EngineFiles {
    /// What is at `real` now, to be moved: its folder, name and id. A link
    /// is moved as itself. A folder holding a protected place, or too much
    /// to check, is refused.
    fn movable(&self, f: &Folder, at: &Place, real: &str) -> FsResult<(Dir, String, Id)> {
        let (dir, name) = self.parent(f, at, real, None)?;
        let id = id_at(&dir, &name).map_err(|e| failed(at, &e))?;
        let id = id.ok_or_else(|| changed(at))?;
        if guard::same_as_protected(&dir, &id) {
            return Err(protected(at));
        }
        holds_none(&dir, &name, &id, at)?;
        Ok((dir, name, id))
    }

    pub(super) fn rename_now(&self, from: &Place, to: &Place, by: &ChangeId) -> FsResult<()> {
        if from.folder != to.folder {
            return Err(FsError::new(
                code::CROSS_FOLDER,
                "Moves stay inside one linked folder.",
            ));
        }
        if from.app != to.app {
            return Err(super::not_linked(to));
        }
        let mut journal = self.journal();
        let f = self.changeable(from, by)?;
        let (src, there) = self.named(&f, from)?;
        let (dst, taken) = self.named(&f, to)?;
        if !there {
            return Err(super::missing(from));
        }
        if taken {
            return Err(FsError::new(
                code::EXISTS,
                format!("Something is already at {}.", to.logical()),
            ));
        }
        if under(&dst, &src) {
            return Err(FsError::new(
                code::EXISTS,
                "A folder cannot move inside itself.",
            ));
        }
        let (sdir, sname, id) = self.movable(&f, from, &src)?;
        let end = journal.changes.len();
        let roots = [src.clone(), dst.clone()];
        let watch = self.watch(&journal, end, &f, (&from.folder, &roots));
        let mut made = Vec::new();
        let (ddir, dname) = self.parent(&f, to, &dst, Some(&mut made))?;
        self.step(Step::Moving);
        let moved = if matches!(id_at(&sdir, &sname), Ok(Some(now)) if now.same(&id)) {
            sys::rename_at(&sdir, &sname, &ddir, &dname, false).map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => FsError::new(
                    code::EXISTS,
                    format!("Something is already at {}.", to.logical()),
                ),
                _ => failed(to, &e),
            })
        } else {
            Err(changed(from))
        };
        if let Err(e) = moved {
            self.unmake(&f, to, &made);
            return Err(e);
        }
        // A new name the file system takes for a protected one.
        if guard::same_as_protected(&ddir, &id) {
            let _ = sys::rename_at(&ddir, &dname, &sdir, &sname, false);
            self.unmake(&f, to, &made);
            return Err(protected(to));
        }
        let _ = (sys::sync_dir(&sdir), sys::sync_dir(&ddir));
        // As it is now, moved: its undo moves it back only if untouched.
        let id = match id_at(&ddir, &dname) {
            Ok(Some(now)) if now.same(&id) => now,
            _ => id,
        };
        // A folder's contents as it left them: its undo needs them so.
        let held = match id.dir && !id.link {
            true => Left::Folder(open_dir(&ddir, &dname).ok().as_ref().and_then(contents)),
            false => Left::Item,
        };
        let did = Did::Moved {
            from: src.clone(),
            to: dst.clone(),
            id,
            held,
        };
        self.watched(&mut journal, &f, watch);
        let change = Change::new(from, by, vec![src, dst], did, made);
        self.record(&mut journal, change);
        Ok(())
    }

    pub(super) fn trash_now(&self, at: &Place, by: &ChangeId) -> FsResult<()> {
        let mut journal = self.journal();
        let f = self.changeable(at, by)?;
        let (real, there) = self.named(&f, at)?;
        if !there {
            return Err(super::missing(at));
        }
        let (dir, name, id) = self.movable(&f, at, &real)?;
        let changes = self.changes.as_ref().ok_or_else(|| changed(at))?;
        let end = journal.changes.len();
        let watch = self.watch(&journal, end, &f, (&at.folder, std::slice::from_ref(&real)));
        let original = f.linked.path.join(&real);
        self.step(Step::Moving);
        let now = changes.clock.now_unix();
        let item = changes
            .trash
            .put((&dir, &name), &original, id, now)
            .map_err(|e| match (e.kind(), e.raw_os_error()) {
                (std::io::ErrorKind::NotFound, _) => changed(at),
                (_, Some(libc::EXDEV)) => FsError::new(
                    code::NOT_FOUND,
                    format!(
                        "{} is on another disk than the Trash, so it cannot be moved there.",
                        at.logical()
                    ),
                ),
                _ => failed(at, &e),
            })?;
        let did = Did::Trashed {
            path: real.clone(),
            item,
        };
        self.watched(&mut journal, &f, watch);
        let change = Change::new(at, by, vec![real], did, Vec::new());
        self.record(&mut journal, change);
        Ok(())
    }
}
