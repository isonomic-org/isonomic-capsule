// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session's changes as the chat's undo lists them, each with what an
//! undo of it would do now. Looking changes nothing.

use harness_core::{AppId, SessionId};
use harness_toolkit::files::{Change as Listing, ChangeKind, ChangeState};
use identity::permissions::Linked;

use super::journal::{overlap, unkept, Change, Did, Left};
use super::noted::contents;
use super::sys::id_at;
use super::walk::open_dir;
use super::EngineFiles;

impl EngineFiles {
    /// Up to `max` changes `session` of `app` made that are not undone,
    /// newest first. One in a folder no longer linked is left out.
    pub(super) fn listed_now(&self, app: &AppId, session: &SessionId, max: usize) -> Vec<Listing> {
        let journal = self.journal();
        let all = &journal.changes;
        let mine = |c: &Change| c.app == *app && c.by.session == *session && !c.forgotten;
        all.iter()
            .enumerate()
            .rev()
            .filter(|(_, c)| mine(c))
            .filter_map(|(i, c)| {
                let first = c.place(c.roots.first().map_or("", String::as_str));
                let linked = self.linked_now(&first).ok()?;
                Some(self.listing(all, i, linked))
            })
            .take(max)
            .collect()
    }

    fn listing(&self, all: &[Change], i: usize, linked: Linked) -> Listing {
        let change = &all[i];
        let later = all[i + 1..].iter().find_map(|later| {
            let touched = |r: &&String| later.roots.iter().any(|o| overlap(r, o));
            (later.folder == change.folder)
                .then(|| change.roots.iter().find(touched))
                .flatten()
        });
        let state = if unkept(all, i).is_some() {
            ChangeState::NotKept
        } else if let Some(path) = later {
            ChangeState::Blocked(path.clone())
        } else {
            match self.changed_since(change, linked) {
                Some(path) => ChangeState::Conflict(path),
                None => ChangeState::Undoable,
            }
        };
        let (what, existed) = match &change.did {
            Did::Wrote { before, .. } => (ChangeKind::Write, vec![before.is_some()]),
            Did::Unkept { .. } => (ChangeKind::Write, vec![true]),
            Did::Moved { .. } => (ChangeKind::Move, vec![true, false]),
            Did::Trashed { .. } => (ChangeKind::Trash, vec![true]),
        };
        Listing {
            by: change.by.clone(),
            folder: change.folder.clone(),
            paths: change.roots.clone(),
            existed,
            what,
            state,
        }
    }

    /// The path that no longer holds what `change` left there, if any: what
    /// an undo not told to overwrite would refuse.
    fn changed_since(&self, change: &Change, linked: Linked) -> Option<String> {
        let path = match &change.did {
            Did::Wrote { path, .. } | Did::Trashed { path, .. } | Did::Unkept { path } => path,
            Did::Moved { to, .. } => to,
        };
        let at = change.place(path);
        let Ok(f) = self.opened(&at, linked) else {
            return Some(path.clone());
        };
        // Whether nothing is at `path`, in a folder that is there.
        let free = |path: &str| {
            let at = change.place(path);
            self.parent(&f, &at, path, None)
                .is_ok_and(|(dir, name)| matches!(id_at(&dir, &name), Ok(None)))
        };
        let held = match &change.did {
            Did::Wrote { after, .. } => self
                .parent(&f, &at, path, None)
                .and_then(|(dir, name)| self.as_written(&at, (&dir, &name), after))
                .is_ok(),
            Did::Unkept { .. } => true,
            Did::Trashed { item, .. } => {
                if !free(path) {
                    return Some(path.clone());
                }
                self.in_trash(&at, item, false).is_ok()
            }
            Did::Moved { from, id, held, .. } => {
                if !free(from) {
                    return Some(from.clone());
                }
                self.parent(&f, &at, path, None).is_ok_and(|(dir, name)| {
                    let same = matches!(id_at(&dir, &name), Ok(Some(now)) if now.unchanged(id));
                    same && match held {
                        Left::Item => true,
                        Left::Folder(noted) => {
                            let now = open_dir(&dir, &name).ok().as_ref().and_then(contents);
                            noted.is_some() && now == *noted
                        }
                    }
                })
            }
        };
        (!held).then(|| path.clone())
    }
}
