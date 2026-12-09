// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What each change did, for its undo. A change is named by its session
//! and call, and keeps the places it touched; a write's earlier content is
//! in the blob store, the app's, linked to the session, so a purge of the
//! session deletes it with the host's other blobs.
//!
//! An undo puts back the places its change touched and nothing else. It is
//! refused with `files.changed_since`, changing nothing, while a later
//! change on the same places is not undone, and also when the place is no
//! longer as the change left it (another program changed it since): an
//! undo never replaces work it did not make. A folder a change made goes
//! once nothing is left in it; one still holding something is tried again
//! after each later undo.

use harness_core::kits::files_errors as code;
use harness_core::{AppId, SessionId};
use harness_toolkit::files::{ChangeId, FsError, FsResult, Place};

use super::change::{changed, failed, sha, Folder};
use super::sys::{self, id_at, Id};
use super::trash::Trashed;
use super::walk::open_file;
use super::EngineFiles;

/// The most changes kept for undo; past it, the oldest goes.
pub const MAX_CHANGES: usize = 4_096;

/// A write's earlier content: its blob and the file's mode.
#[derive(Clone, Debug)]
pub struct Before {
    pub blob: String,
    pub mode: u32,
}

/// What one change did.
#[derive(Clone, Debug)]
pub enum Did {
    /// Wrote `path`; `before` is what was there (none: it was made), and
    /// `after` the digest of what was written.
    Wrote {
        path: String,
        before: Option<Before>,
        after: [u8; 32],
    },
    /// Moved `id` from `from` to `to`.
    Moved { from: String, to: String, id: Id },
    /// Moved `path` to the Trash.
    Trashed { path: String, item: Trashed },
}

/// One change, kept for its undo.
#[derive(Clone, Debug)]
pub struct Change {
    pub app: AppId,
    pub by: ChangeId,
    pub folder: String,
    pub label: String,
    /// The real paths it touched, inside the folder.
    pub roots: Vec<String>,
    pub did: Did,
    /// The folders it made, outermost first.
    pub made: Vec<String>,
    /// Its session was purged: what was kept is gone; the places stay, so
    /// an earlier change on them still waits for it.
    pub forgotten: bool,
}

impl Change {
    pub fn new(at: &Place, by: &ChangeId, roots: Vec<String>, did: Did, made: Vec<String>) -> Self {
        Self {
            app: at.app.clone(),
            by: by.clone(),
            folder: at.folder.clone(),
            label: at.label.clone(),
            roots,
            did,
            made,
            forgotten: false,
        }
    }

    fn blob(&self) -> Option<String> {
        match &self.did {
            Did::Wrote {
                before: Some(b), ..
            } => Some(b.blob.clone()),
            _ => None,
        }
    }

    fn place(&self, path: &str) -> Place {
        Place {
            app: self.app.clone(),
            folder: self.folder.clone(),
            label: self.label.clone(),
            read_only: false,
            path: path.to_owned(),
        }
    }
}

/// Every change kept, oldest first, and the folders made by changes
/// already undone that still held something.
#[derive(Default)]
pub struct Journal {
    pub changes: Vec<Change>,
    pending: Vec<(AppId, String, String, String)>,
}

fn under(path: &str, root: &str) -> bool {
    root.is_empty() || path == root || path.starts_with(&format!("{root}/"))
}

fn overlap(a: &str, b: &str) -> bool {
    under(a, b) || under(b, a)
}

fn since(at: &Place) -> FsError {
    FsError::new(
        code::CHANGED_SINCE,
        format!(
            "{} was changed since; undo that change first, or leave it.",
            at.logical()
        ),
    )
}

impl EngineFiles {
    /// Keep `change` for its undo, once it is made.
    pub(super) fn record(&self, journal: &mut Journal, change: Change) {
        if journal.changes.len() >= MAX_CHANGES {
            let oldest = journal.changes.remove(0);
            self.let_go(oldest.blob().into_iter().collect());
        }
        journal.changes.push(change);
    }

    pub(super) fn undo_now(&self, app: &AppId, by: &ChangeId) -> FsResult<()> {
        let mut journal = self.journal();
        let found = journal
            .changes
            .iter()
            .rposition(|c| c.app == *app && c.by == *by);
        let Some(i) = found else { return Ok(()) };
        let change = journal.changes[i].clone();
        if change.forgotten {
            return Ok(());
        }
        let later = journal.changes[i + 1..].iter().find_map(|later| {
            let touched = |r: &&String| later.roots.iter().any(|o| overlap(r, o));
            (later.folder == change.folder)
                .then(|| change.roots.iter().find(touched))
                .flatten()
        });
        if let Some(path) = later {
            return Err(FsError::new(
                code::CHANGED_SINCE,
                format!("A later change touched {path}. Undo that change first."),
            ));
        }
        let first = change.place(change.roots.first().map_or("", String::as_str));
        let linked = self.linked_now(&first)?;
        if !linked.writable {
            return Err(FsError::new(
                code::READ_ONLY,
                format!("{} is linked for reading only.", change.label),
            ));
        }
        let f = self.opened(&first, linked)?;
        self.put_back(&f, &change)?;
        // What was put back is, for the earlier change that left the place
        // as it was before, the very item it left there: a file put back by
        // a write's undo is a new file with the old content. An earlier
        // move to that place now names what is there.
        let restored = match &change.did {
            Did::Wrote { path, .. } | Did::Trashed { path, .. } => path,
            Did::Moved { from, .. } => from,
        };
        let at = change.place(restored);
        let now = self.parent(&f, &at, restored, None).ok();
        let now = now.and_then(|(dir, name)| id_at(&dir, &name).ok().flatten());
        // Only the latest earlier change on that place left it there.
        let last = journal.changes[..i]
            .iter_mut()
            .rev()
            .find(|c| c.folder == change.folder && c.roots.iter().any(|r| overlap(r, restored)));
        if let Some(Change {
            did: Did::Moved { to, id, .. },
            ..
        }) = last
        {
            if let (true, Some(now)) = (to == restored, now) {
                *id = now;
            }
        }
        journal.changes.remove(i);
        self.let_go(change.blob().into_iter().collect());
        for made in change.made.iter().rev() {
            let made = (
                app.clone(),
                change.folder.clone(),
                change.label.clone(),
                made.clone(),
            );
            journal.pending.push(made);
        }
        self.sweep(&mut journal);
        Ok(())
    }

    /// Put back what `change` did, if its places are as it left them.
    fn put_back(&self, f: &Folder, change: &Change) -> FsResult<()> {
        match &change.did {
            Did::Wrote {
                path,
                before,
                after,
            } => {
                let at = change.place(path);
                let (dir, name) = self.parent(f, &at, path, None).map_err(|_| since(&at))?;
                let now = id_at(&dir, &name).map_err(|e| failed(&at, &e))?;
                let now = now
                    .filter(|id| !id.dir && !id.link)
                    .ok_or_else(|| since(&at))?;
                let file = open_file(&dir, &name).map_err(|_| since(&at))?;
                let file = file.ok_or_else(|| since(&at))?;
                let mut bytes = Vec::new();
                let limit = self.pre_image_max.max(1 << 20).saturating_mul(2);
                std::io::Read::read_to_end(&mut std::io::Read::take(file, limit), &mut bytes)
                    .map_err(|e| failed(&at, &e))?;
                if sha(&bytes) != *after {
                    return Err(since(&at));
                }
                let Some(before) = before else {
                    return sys::unlink_at(&dir, &name, false).map_err(|e| failed(&at, &e));
                };
                let old = self.kept(&change.app, &before.blob).ok_or_else(|| {
                    FsError::new(
                        code::NOT_FOUND,
                        format!("What {} held before is no longer kept.", at.logical()),
                    )
                })?;
                let temp = sys::temp_name(&name);
                sys::write_new(&dir, &temp, Some(before.mode), &old, &|| {})
                    .map_err(|e| failed(&at, &e))?;
                let same = matches!(id_at(&dir, &name), Ok(Some(id)) if id.same(&now));
                let placed = if same {
                    sys::rename_at(&dir, &temp, &dir, &name, true).map_err(|e| failed(&at, &e))
                } else {
                    Err(changed(&at))
                };
                if placed.is_err() {
                    let _ = sys::unlink_at(&dir, &temp, false);
                }
                let _ = sys::sync_dir(&dir);
                placed
            }
            Did::Moved { from, to, id } => {
                let (back, at) = (change.place(from), change.place(to));
                let (tdir, tname) = self.parent(f, &at, to, None).map_err(|_| since(&at))?;
                let now = id_at(&tdir, &tname).map_err(|e| failed(&at, &e))?;
                if !now.is_some_and(|now| now.unchanged(id)) {
                    return Err(since(&at));
                }
                let (fdir, fname) = self
                    .parent(f, &back, from, None)
                    .map_err(|_| since(&back))?;
                sys::rename_at(&tdir, &tname, &fdir, &fname, false).map_err(|e| {
                    match e.kind() {
                        std::io::ErrorKind::AlreadyExists => since(&back),
                        _ => failed(&back, &e),
                    }
                })?;
                let _ = (sys::sync_dir(&tdir), sys::sync_dir(&fdir));
                Ok(())
            }
            Did::Trashed { path, item } => {
                let at = change.place(path);
                let trash = &self.changes.as_ref().ok_or_else(|| since(&at))?.trash;
                let (dir, name) = self.parent(f, &at, path, None).map_err(|_| since(&at))?;
                if !trash.holds(item) {
                    return Err(since(&at));
                }
                trash
                    .take_back(item, (&dir, &name))
                    .map_err(|e| match e.kind() {
                        std::io::ErrorKind::AlreadyExists => since(&at),
                        _ => failed(&at, &e),
                    })
            }
        }
    }

    /// Remove the folders undone changes made that are empty now.
    fn sweep(&self, journal: &mut Journal) {
        // Deepest first, so a folder emptied of an emptied folder goes too.
        journal
            .pending
            .sort_by_key(|(_, _, _, path)| std::cmp::Reverse(path.matches('/').count()));
        let pending = std::mem::take(&mut journal.pending);
        for (app, folder, label, path) in pending {
            let at = Place {
                app: app.clone(),
                folder: folder.clone(),
                label: label.clone(),
                read_only: false,
                path: path.clone(),
            };
            let Ok(linked) = self.linked_now(&at) else {
                continue;
            };
            let Ok(f) = self.opened(&at, linked) else {
                continue;
            };
            let Ok((dir, name)) = self.parent(&f, &at, &path, None) else {
                continue;
            };
            let gone = match sys::unlink_at(&dir, &name, true) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
            if !gone {
                journal.pending.push((app, folder, label, path));
            }
        }
    }

    pub(super) fn forget_now(&self, sessions: &[SessionId]) -> FsResult<()> {
        let mut journal = self.journal();
        let mut blobs = Vec::new();
        for c in journal
            .changes
            .iter_mut()
            .filter(|c| sessions.contains(&c.by.session) && !c.forgotten)
        {
            blobs.extend(c.blob());
            if let Did::Wrote { before, .. } = &mut c.did {
                *before = None;
            }
            c.made.clear();
            c.forgotten = true;
        }
        self.let_go(blobs);
        Ok(())
    }
}
