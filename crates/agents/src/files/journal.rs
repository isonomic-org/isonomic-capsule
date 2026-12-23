// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What each change did, for its undo. A change is named by its session
//! and call, and keeps the places it touched; a write's earlier content is
//! in the blob store, the app's, linked to the session, so a purge of the
//! session deletes it with the host's other blobs.
//!
//! An undo puts back the places its change touched and nothing else. It is
//! refused with `files.changed_since`, changing nothing, while a later
//! change on the same places is not undone, and with `files.undo_conflict`
//! when a place is no longer as the change left it, or a folder above it
//! is no longer a folder (another program changed it since): an undo
//! never replaces work it did not make. A folder a change made goes
//! once nothing is left in it; one still holding something is tried again
//! after each later undo.

use harness_core::kits::files_errors as code;
use harness_core::{AppId, SessionId};
use harness_toolkit::files::{ChangeId, FileSystem, FsError, FsResult, Place};

use super::sys::{self, id_at, Id};
use super::trash::Trashed;
use super::EngineFiles;

/// The most changes kept for undo; past it, the oldest goes.
pub const MAX_CHANGES: usize = 4_096;
/// The most changes let go of that are still told apart from changes
/// that never were.
pub const MAX_DROPPED: usize = 65_536;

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
    /// Wrote `path`, a file over the kept limit, as a change its call was
    /// told cannot be undone: nothing was kept.
    Unkept { path: String },
    /// Moved `id` from `from` to `to`, and what it left there (`held`).
    Moved {
        from: String,
        to: String,
        id: Id,
        held: Left,
    },
    /// Moved `path` to the Trash.
    Trashed { path: String, item: Trashed },
}

/// What a move left at its destination, beyond the item itself.
#[derive(Clone, Debug)]
pub enum Left {
    /// Not a folder: the item's own numbers say it all.
    Item,
    /// A folder, and what it should hold now
    /// ([`contents`](super::noted::contents); kept current by `watch`).
    /// `None`: it could not be read, and the move's undo is refused.
    Folder(Option<super::noted::Noted>),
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

    pub(super) fn place(&self, path: &str) -> Place {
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
    /// Changes let go of past [`MAX_CHANGES`], newest last, at most
    /// [`MAX_DROPPED`] of them: their undo says so.
    dropped: std::collections::VecDeque<(AppId, ChangeId)>,
    pending: Vec<(AppId, String, String, String)>,
    /// The undos that overwrote what was changed outside the engine
    /// since, newest last, each with what it moved to the Trash; at most
    /// [`MAX_CHANGES`] of them, for all apps together. A purged session's
    /// go with it.
    overwrote: std::collections::VecDeque<(AppId, ChangeId, Vec<String>)>,
}

fn under(path: &str, root: &str) -> bool {
    root.is_empty() || path == root || path.starts_with(&format!("{root}/"))
}

pub(super) fn overlap(a: &str, b: &str) -> bool {
    under(a, b) || under(b, a)
}

/// The place no longer holds what the change left there: changed some
/// other way since, and the undo would replace that.
pub(super) fn conflict(at: &Place) -> FsError {
    FsError::new(
        code::UNDO_CONFLICT,
        format!(
            "{} was changed since this change was made, so undoing it would overwrite that. Nothing was undone.",
            at.logical()
        ),
    )
}

/// The place of change `i`, or of a later change on its places, that kept
/// nothing: change `i` can no longer be undone.
pub(super) fn unkept(changes: &[Change], i: usize) -> Option<&str> {
    let change = &changes[i];
    changes[i..].iter().find_map(|c| match &c.did {
        Did::Unkept { path }
            if c.folder == change.folder
                && change
                    .roots
                    .iter()
                    .any(|r| c.roots.iter().any(|o| overlap(r, o))) =>
        {
            Some(path.as_str())
        }
        _ => None,
    })
}

/// One change as the service lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub by: ChangeId,
    /// The linked folder's id.
    pub folder: String,
    /// The places it touched, inside the folder.
    pub places: Vec<String>,
    /// Whether it can still be undone: it kept what it replaced, its
    /// session was not purged, and no later change on its places kept
    /// nothing.
    pub undoable: bool,
}

impl EngineFiles {
    /// The answer to an undo that a change to `path`, which kept nothing,
    /// stands in the way of.
    pub(super) fn cannot_undo(&self, path: &str) -> FsError {
        FsError::new(
            code::NOT_FOUND,
            format!(
                "This change cannot be undone: a change to {path} kept nothing, since the file was over the {} bytes kept for an undo.",
                self.pre_image_max
            ),
        )
    }

    /// The changes kept for `app`, oldest first.
    pub fn changes(&self, app: &AppId) -> Vec<Listed> {
        let journal = self.journal();
        let all = &journal.changes;
        let listed = all.iter().enumerate().filter(|(_, c)| c.app == *app);
        listed
            .map(|(i, c)| Listed {
                by: c.by.clone(),
                folder: c.folder.clone(),
                places: c.roots.clone(),
                undoable: !c.forgotten && unkept(all, i).is_none(),
            })
            .collect()
    }

    /// Keep `change` for its undo, once it is made.
    pub(super) fn record(&self, journal: &mut Journal, change: Change) {
        if journal.changes.len() >= self.max_changes {
            let oldest = journal.changes.remove(0);
            self.let_go(oldest.blob().into_iter().collect());
            if !oldest.forgotten {
                if journal.dropped.len() >= MAX_DROPPED {
                    journal.dropped.pop_front();
                }
                journal.dropped.push_back((oldest.app, oldest.by));
            }
            // A folder it kept for its own undo may go now.
            self.sweep(journal);
        }
        journal.changes.push(change);
    }

    /// The undos for `app` that overwrote what was changed outside the
    /// engine since their change, oldest first, each with the paths inside
    /// its folder that it moved to the Trash: of the last [`MAX_CHANGES`]
    /// such undos of every app, less those of purged sessions.
    pub fn overwritten(&self, app: &AppId) -> Vec<(ChangeId, Vec<String>)> {
        let journal = self.journal();
        let mine = journal.overwrote.iter().filter(|(a, _, _)| a == app);
        mine.map(|(_, by, moved)| (by.clone(), moved.clone()))
            .collect()
    }

    pub(super) fn undo_now(&self, app: &AppId, by: &ChangeId, overwrite: bool) -> FsResult<()> {
        let mut journal = self.journal();
        let found = journal
            .changes
            .iter()
            .rposition(|c| c.app == *app && c.by == *by);
        let Some(i) = found else {
            let dropped = journal.dropped.iter().any(|(a, b)| a == app && b == by);
            if dropped {
                return Err(FsError::new(
                    code::NOT_FOUND,
                    format!(
                        "This change can no longer be undone: only the last {} changes are kept for undo.",
                        self.max_changes
                    ),
                ));
            }
            return Ok(());
        };
        let change = journal.changes[i].clone();
        if change.forgotten {
            return Ok(());
        }
        if let Some(path) = unkept(&journal.changes, i) {
            return Err(self.cannot_undo(path));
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
        let linked = self.linked_now(&first);
        // A folder unlinked and linked again is a new one, so nothing is put
        // back in it. Linked again for reading only, the refusal says that.
        let reading_only = match &linked {
            Ok(linked) => !linked.writable,
            Err(_) => FileSystem::linked(self, app)
                .iter()
                .any(|l| l.label == change.label && l.read_only),
        };
        if reading_only {
            return Err(FsError::new(
                code::READ_ONLY,
                format!("{} is linked for reading only.", change.label),
            ));
        }
        let linked = linked?;
        let f = self.opened(&first, linked)?;
        let watch = self.watch(&journal, i, &f, (&change.folder, &change.roots));
        // Told to overwrite: what is in the way goes to the Trash first.
        let cleared = match overwrite {
            true => self.clear(&f, &change)?,
            false => Default::default(),
        };
        if let Err(e) = self.put_back(&f, &change, overwrite) {
            self.unclear(&f, &change, cleared);
            return Err(e);
        }
        // What was put back is, for the earlier change that left the place
        // as it was before, the very item it left there: a file put back by
        // a write's undo is a new file with the old content. An earlier
        // move to that place now names what is there.
        let restored = match &change.did {
            Did::Wrote { path, .. } | Did::Trashed { path, .. } | Did::Unkept { path } => path,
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
        // Noted once the folders this undo made are gone too.
        self.watched(&mut journal, &f, watch);
        let moved = cleared.moved();
        if !moved.is_empty() {
            if journal.overwrote.len() >= MAX_CHANGES {
                journal.overwrote.pop_front();
            }
            journal
                .overwrote
                .push_back((app.clone(), by.clone(), moved));
        }
        Ok(())
    }

    /// Remove the folders undone changes made that are empty now and that
    /// no change still to be undone has a place in.
    fn sweep(&self, journal: &mut Journal) {
        // Deepest first, so a folder emptied of an emptied folder goes too.
        journal
            .pending
            .sort_by_key(|(_, _, _, path)| std::cmp::Reverse(path.matches('/').count()));
        let pending = std::mem::take(&mut journal.pending);
        for (app, folder, label, path) in pending {
            // A change still to be undone has a place in it (moved or
            // trashed out, to come back with its undo): it stays for now.
            let held = journal.changes.iter().any(|c| {
                !c.forgotten
                    && c.folder == folder
                    && c.roots.iter().any(|r| r != &path && under(r, &path))
            });
            if held {
                journal.pending.push((app, folder, label, path));
                continue;
            }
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
            // A moved folder that holds it is noted again once it goes.
            let end = journal.changes.len();
            let roots = std::slice::from_ref(&path);
            let watch = self.watch(journal, end, &f, (&folder, roots));
            let gone = match sys::unlink_at(&dir, &name, true) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
            self.watched(journal, &f, watch);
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
        journal
            .overwrote
            .retain(|(_, by, _)| !sessions.contains(&by.session));
        // Their places no longer keep the folders made before them.
        self.sweep(&mut journal);
        Ok(())
    }
}
