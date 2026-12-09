// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An undo's own step: put back what one change did, if its places are as
//! it left them. What is removed or replaced is first checked to be the
//! very file the change left (the one opened is the one named, and its
//! content is what was written); a file the change made is then moved
//! aside under a fresh name, checked again there, and only then removed,
//! so a file another program put at the name in between is never
//! removed: it is moved back.

use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;

use cap_std::fs::Dir;
use harness_core::kits::files_errors as code;
use harness_toolkit::files::{FsError, FsResult, Place};

use super::change::{failed, protected, sha, Folder};
use super::guard;
use super::journal::{conflict, Change, Did, Left};
use super::moves::holds_none;
use super::noted::contents;
use super::sys::{self, id_at, Id};
use super::trash::Trashed;
use super::walk::{open_dir, open_file};
use super::{EngineFiles, Step};

impl EngineFiles {
    /// Put back what `change` did, if its places are as it left them; told
    /// to overwrite, once `clear` moved what was in the way to the Trash.
    pub(super) fn put_back(&self, f: &Folder, change: &Change, overwrite: bool) -> FsResult<()> {
        match &change.did {
            Did::Wrote {
                path,
                before,
                after,
            } => {
                let at = change.place(path);
                // Told to overwrite, a file the change made under a folder
                // removed since is gone with it: nothing to remove. A
                // folder above that is now a file still refuses.
                if overwrite && before.is_none() && self.above(f, change, path)?.is_none() {
                    return Ok(());
                }
                let (dir, name) = self.parent(f, &at, path, None).map_err(|_| conflict(&at))?;
                // Told to overwrite, the place may be empty by now.
                let empty = overwrite && matches!(id_at(&dir, &name), Ok(None));
                let now = match empty {
                    true => None,
                    false => Some(self.as_written(&at, (&dir, &name), after)?),
                };
                let Some(before) = before else {
                    return match &now {
                        Some(now) => self.remove(&at, (&dir, &name), now),
                        None => Ok(()),
                    };
                };
                let old = self.kept_before(change, &at, &before.blob)?;
                let temp = sys::temp_name(&name);
                sys::write_new(&dir, &temp, Some(before.mode & 0o777), &old, &|| {})
                    .map_err(|e| failed(&at, &e))?;
                let placed = match &now {
                    Some(now) if matches!(id_at(&dir, &name), Ok(Some(id)) if id.unchanged(now)) => {
                        sys::rename_at(&dir, &temp, &dir, &name, true).map_err(|e| failed(&at, &e))
                    }
                    Some(_) => Err(conflict(&at)),
                    // Into the empty place, replacing nothing.
                    None => sys::rename_at(&dir, &temp, &dir, &name, false).map_err(|e| {
                        match e.kind() {
                            std::io::ErrorKind::AlreadyExists => conflict(&at),
                            _ => failed(&at, &e),
                        }
                    }),
                };
                if placed.is_err() {
                    let _ = sys::unlink_at(&dir, &temp, false);
                }
                let _ = sys::sync_dir(&dir);
                placed
            }
            // `undo_now` answers such a change first, the same way.
            Did::Unkept { path } => Err(self.cannot_undo(path)),
            Did::Moved { from, to, id, held } => {
                let held = if overwrite { &Left::Item } else { held };
                self.move_back(f, change, (from, to), (id, held), overwrite)
            }
            Did::Trashed { path, item } => {
                let at = change.place(path);
                let trash = &self.changes.as_ref().ok_or_else(|| conflict(&at))?.trash;
                let (dir, name) = self.parent(f, &at, path, None).map_err(|_| conflict(&at))?;
                self.in_trash(&at, item, overwrite)?;
                trash
                    .take_back(item, (&dir, &name))
                    .map_err(|e| match e.kind() {
                        std::io::ErrorKind::AlreadyExists => conflict(&at),
                        _ => failed(&at, &e),
                    })
            }
        }
    }

    /// What `change` kept of `at` before it, from the blob store.
    pub(super) fn kept_before(&self, change: &Change, at: &Place, blob: &str) -> FsResult<Vec<u8>> {
        self.kept(&change.app, blob).ok_or_else(|| {
            FsError::new(
                code::NOT_FOUND,
                format!("What {} held before is no longer kept.", at.logical()),
            )
        })
    }

    /// Whether `item` can come back from the Trash to `at`: still there,
    /// and as it was put there; told to overwrite, the same item changed
    /// since comes back too.
    pub(super) fn in_trash(&self, at: &Place, item: &Trashed, overwrite: bool) -> FsResult<()> {
        let trash = &self.changes.as_ref().ok_or_else(|| conflict(at))?.trash;
        if !trash.has_name(item) {
            return Err(FsError::new(
                code::NOT_FOUND,
                format!(
                    "{} is no longer in the Trash, so it cannot be put back.",
                    at.logical()
                ),
            ));
        }
        let held = match overwrite {
            true => trash.holds_same(item),
            false => trash.holds(item),
        };
        held.then_some(()).ok_or_else(|| conflict(at))
    }

    /// The file at `name` if it is still what was written (`after`): a
    /// regular file, the one opened is the one named, untouched since it
    /// was looked at, holding what was written.
    pub(super) fn as_written(
        &self,
        at: &Place,
        (dir, name): (&Dir, &str),
        after: &[u8; 32],
    ) -> FsResult<Id> {
        let now = id_at(dir, name).map_err(|e| failed(at, &e))?;
        let now = now
            .filter(|id| !id.dir && !id.link)
            .ok_or_else(|| conflict(at))?;
        let file = open_file(dir, name).map_err(|_| conflict(at))?;
        let file = file.ok_or_else(|| conflict(at))?;
        let meta = file.metadata().map_err(|e| failed(at, &e))?;
        let opened = Id {
            dev: meta.dev(),
            ino: meta.ino(),
            dir: false,
            link: false,
            changed: (meta.mtime(), meta.mtime_nsec(), meta.len()),
        };
        if !opened.unchanged(&now) {
            return Err(conflict(at));
        }
        let mut bytes = Vec::new();
        let limit = self.pre_image_max.max(1 << 20).saturating_mul(2);
        file.take(limit)
            .read_to_end(&mut bytes)
            .map_err(|e| failed(at, &e))?;
        if sha(&bytes) != *after {
            return Err(conflict(at));
        }
        Ok(now)
    }

    /// Remove the file `now` at `name`: moved aside under a fresh name
    /// without replacing anything, checked to be `now` there, then
    /// removed. Anything else that arrived is moved back.
    fn remove(&self, at: &Place, (dir, name): (&Dir, &str), now: &Id) -> FsResult<()> {
        self.step(Step::Removing);
        let aside = sys::temp_name(name);
        sys::rename_at(dir, name, dir, &aside, false).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => conflict(at),
            _ => failed(at, &e),
        })?;
        let moved = id_at(dir, &aside).map_err(|e| failed(at, &e))?;
        if moved.is_some_and(|id| id.unchanged(now)) {
            sys::unlink_at(dir, &aside, false).map_err(|e| failed(at, &e))?;
            let _ = sys::sync_dir(dir);
            return Ok(());
        }
        // Not the file the change made: back where it was, replacing
        // nothing. Should a new one be there by now, it stays aside.
        sys::rename_at(dir, &aside, dir, name, false).map_err(|e| failed(at, &e))?;
        Err(conflict(at))
    }

    /// Move an item back from `to` to `from`, if it is untouched since and
    /// moving it back reaches no protected place.
    fn move_back(
        &self,
        f: &Folder,
        change: &Change,
        (from, to): (&str, &str),
        (id, held): (&Id, &Left),
        overwrite: bool,
    ) -> FsResult<()> {
        let (back, at) = (change.place(from), change.place(to));
        if back.protected() || guard::path_named(from) {
            return Err(protected(&back));
        }
        let (tdir, tname) = self.parent(f, &at, to, None).map_err(|_| conflict(&at))?;
        let now = id_at(&tdir, &tname).map_err(|e| failed(&at, &e))?;
        // Told to overwrite, the same item edited since goes back as it is.
        let now = now
            .filter(|now| match overwrite {
                true => now.same(id),
                false => now.unchanged(id),
            })
            .ok_or_else(|| conflict(&at))?;
        // A folder that came to hold a protected place since stays.
        holds_none(&tdir, &tname, &now, &at)?;
        // A folder whose contents changed since stays too, as does one
        // that could not be read then or now.
        if let Left::Folder(noted) = held {
            let now = open_dir(&tdir, &tname).ok().as_ref().and_then(contents);
            if noted.is_none() || now != *noted {
                return Err(conflict(&at));
            }
        }
        let (fdir, fname) = self
            .parent(f, &back, from, None)
            .map_err(|_| conflict(&back))?;
        sys::rename_at(&tdir, &tname, &fdir, &fname, false).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => conflict(&back),
            _ => failed(&back, &e),
        })?;
        // The name it is back at, taken by the file system for a protected
        // one: it goes where it was again.
        if guard::same_as_protected(&fdir, &now) {
            let _ = sys::rename_at(&fdir, &fname, &tdir, &tname, false);
            return Err(protected(&back));
        }
        let _ = (sys::sync_dir(&tdir), sys::sync_dir(&fdir));
        Ok(())
    }
}
