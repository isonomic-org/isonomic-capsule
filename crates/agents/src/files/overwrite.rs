// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An undo the person confirmed may overwrite what was changed outside
//! the engine since (`undo_with(.., overwrite: true)`). Before its change
//! is put back, whatever is in the way goes to the Trash, never away: at
//! a written file's place, whatever is there other than what was written;
//! at a trashed or moved item's place, whatever is there now; and inside
//! a moved folder, whatever was added at a path it did not hold. A folder
//! above a place that was removed is made again.
//!
//! All or nothing: every place and every folder above them is checked
//! before anything is moved; a folder above a place that is now a file,
//! a protected place, what a write kept no longer there, an item no
//! longer in the Trash, or a moved item that is no longer the one moved,
//! refuses the undo and nothing changes.
//! Should putting back fail after that, what went to the Trash comes back.

use cap_std::fs::Dir;
use harness_core::kits::files_errors as code;
use harness_toolkit::files::{FsError, FsResult, Place};

use super::change::{failed, protected, Folder};
use super::guard;
use super::journal::{conflict, Change, Did, Left};
use super::moves::holds_none;
use super::noted::added;
use super::sys::{id_at, Id};
use super::trash::Trashed;
use super::walk::open_dir;
use super::{EngineFiles, Step};

/// What an overwriting undo moved to the Trash, with the path inside the
/// folder each was at, and the folders it made again.
#[derive(Default)]
pub(super) struct Cleared {
    items: Vec<(String, Trashed)>,
    made: Vec<String>,
}

impl Cleared {
    /// The paths inside the folder of what went to the Trash.
    pub(super) fn moved(&self) -> Vec<String> {
        self.items.iter().map(|(p, _)| p.clone()).collect()
    }
}

/// One thing to move to the Trash: where it is and what it is.
struct Aside {
    dir: Dir,
    name: String,
    path: String,
    id: Id,
}

fn not_a_folder(at: &Place) -> FsError {
    FsError::new(
        code::UNDO_CONFLICT,
        format!(
            "{} is no longer a folder, so nothing can be put back inside it. Nothing was undone.",
            at.logical()
        ),
    )
}

fn join(dir: &str, name: &str) -> String {
    match dir.is_empty() {
        true => name.to_owned(),
        false => format!("{dir}/{name}"),
    }
}

impl EngineFiles {
    /// The folder `real` is in and its name, or `None` when a folder above
    /// it is gone (to be made again). Refused if one is no longer a folder.
    pub(super) fn above(
        &self,
        f: &Folder,
        change: &Change,
        real: &str,
    ) -> FsResult<Option<(Dir, String)>> {
        let (dir, name) = real.rsplit_once('/').unwrap_or(("", real));
        let mut here = f
            .root
            .try_clone()
            .map_err(|e| failed(&change.place(real), &e))?;
        let mut so_far = String::new();
        for step in dir.split('/').filter(|s| !s.is_empty()) {
            so_far = join(&so_far, step);
            let at = change.place(&so_far);
            match id_at(&here, step).map_err(|e| failed(&at, &e))? {
                None => return Ok(None),
                Some(id) if id.dir && !id.link => {}
                Some(_) => return Err(not_a_folder(&at)),
            }
            here = open_dir(&here, step).map_err(|_| not_a_folder(&at))?;
        }
        // The folders above are the ones the change knew: the walk the
        // change took refuses a protected one.
        if !dir.is_empty() {
            self.parent(f, &change.place(real), real, None)?;
        }
        Ok(Some((here, name.to_owned())))
    }

    /// What is at `real` now, if anything, to go to the Trash: checked to
    /// be movable. `keep` says whether it is what the change left.
    fn in_the_way(
        &self,
        f: &Folder,
        change: &Change,
        real: &str,
        keep: &dyn Fn(&Dir, &str) -> bool,
    ) -> FsResult<Option<Aside>> {
        let at = change.place(real);
        let Some((dir, name)) = self.above(f, change, real)? else {
            return Ok(None);
        };
        let Some(id) = id_at(&dir, &name).map_err(|e| failed(&at, &e))? else {
            return Ok(None);
        };
        if keep(&dir, &name) {
            return Ok(None);
        }
        if guard::path_named(real) || guard::same_as_protected(&dir, &id) {
            return Err(protected(&at));
        }
        holds_none(&dir, &name, &id, &at)?;
        let path = real.to_owned();
        Ok(Some(Aside {
            dir,
            name,
            path,
            id,
        }))
    }

    /// What was added inside the folder `change` moved, now at `to`, since
    /// the move noted it. A moved item that is no longer the one moved
    /// cannot go back, and refuses the undo.
    fn added_inside(&self, f: &Folder, change: &Change, to: &str) -> FsResult<Vec<Aside>> {
        let Did::Moved { id, held, .. } = &change.did else {
            return Ok(Vec::new());
        };
        let at = change.place(to);
        let (tdir, tname) = self.parent(f, &at, to, None).map_err(|_| conflict(&at))?;
        let now = id_at(&tdir, &tname).map_err(|e| failed(&at, &e))?;
        let now = now.filter(|now| now.same(id)).ok_or_else(|| {
            FsError::new(
                code::UNDO_CONFLICT,
                format!(
                    "{} is no longer what this change moved, so it cannot be moved back. Nothing was undone.",
                    at.logical()
                ),
            )
        })?;
        holds_none(&tdir, &tname, &now, &at)?;
        let Left::Folder(Some(noted)) = held else {
            return Ok(Vec::new());
        };
        let Some(paths) = &noted.paths else {
            return Ok(Vec::new());
        };
        let inside = open_dir(&tdir, &tname).map_err(|_| conflict(&at))?;
        let found = added(&inside, paths).ok_or_else(|| conflict(&at))?;
        let mut out = Vec::new();
        for (dir, name, rel) in found {
            let path = join(to, &rel);
            let here = change.place(&path);
            let id = id_at(&dir, &name).map_err(|e| failed(&here, &e))?;
            let Some(id) = id else { continue };
            if guard::path_named(&path) || guard::same_as_protected(&dir, &id) {
                return Err(protected(&here));
            }
            holds_none(&dir, &name, &id, &here)?;
            out.push(Aside {
                dir,
                name,
                path,
                id,
            });
        }
        Ok(out)
    }

    /// Clear the way for `change`'s undo told to overwrite: checked
    /// first, then what is in the way moved to the Trash, and the folders
    /// above made again.
    pub(super) fn clear(&self, f: &Folder, change: &Change) -> FsResult<Cleared> {
        let changes = self
            .changes
            .as_ref()
            .ok_or_else(|| conflict(&change.place("")))?;
        let nothing = |_: &Dir, _: &str| false;
        let (aside, put) = match &change.did {
            Did::Wrote {
                path,
                before,
                after,
            } => {
                let at = change.place(path);
                let written =
                    |dir: &Dir, name: &str| self.as_written(&at, (dir, name), after).is_ok();
                if let Some(before) = before {
                    self.kept_before(change, &at, &before.blob)?;
                }
                let aside = self.in_the_way(f, change, path, &written)?;
                let put = before.as_ref().map(|_| path.clone());
                (aside.into_iter().collect::<Vec<_>>(), put)
            }
            Did::Unkept { path } => return Err(self.cannot_undo(path)),
            Did::Trashed { path, item } => {
                let at = change.place(path);
                self.in_trash(&at, item, true)?;
                let aside = self.in_the_way(f, change, path, &nothing)?;
                (aside.into_iter().collect(), Some(path.clone()))
            }
            Did::Moved { from, to, .. } => {
                let back = change.place(from);
                if back.protected() || guard::path_named(from) {
                    return Err(protected(&back));
                }
                let mut aside = self.added_inside(f, change, to)?;
                aside.extend(self.in_the_way(f, change, from, &nothing)?);
                (aside, Some(from.clone()))
            }
        };
        if let Some(put) = &put {
            // A folder above that is now a file refuses before anything.
            self.above(f, change, put)?;
        }
        let mut cleared = Cleared::default();
        let now = changes.clock.now_unix();
        for a in aside {
            let at = change.place(&a.path);
            let original = f.linked.path.join(&a.path);
            match changes.trash.put((&a.dir, &a.name), &original, a.id, now) {
                Ok(item) => cleared.items.push((a.path, item)),
                Err(e) => {
                    self.unclear(f, change, cleared);
                    return Err(failed(&at, &e));
                }
            }
        }
        if let Some(put) = &put {
            let at = change.place(put);
            if let Err(e) = self.parent(f, &at, put, Some(&mut cleared.made)) {
                self.unclear(f, change, cleared);
                return Err(e);
            }
        }
        self.step(Step::Cleared);
        Ok(cleared)
    }

    /// Undo what `clear` did: each item back from the Trash where it was,
    /// replacing nothing, and the folders it made removed if empty.
    pub(super) fn unclear(&self, f: &Folder, change: &Change, cleared: Cleared) {
        let Some(changes) = self.changes.as_ref() else {
            return;
        };
        self.unmake(f, &change.place(""), &cleared.made);
        for (path, item) in cleared.items.into_iter().rev() {
            if let Ok((dir, name)) = self.parent(f, &change.place(&path), &path, None) {
                let _ = changes.trash.take_back(&item, (&dir, &name));
            }
        }
    }
}
