// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a folder the engine moved should hold now, for that move's undo.
//! A move notes what the folder held as it left it. Every later change or
//! undo of the engine's own inside it notes it again, once made, but only
//! if the folder held just before exactly what was noted: so the engine's
//! own changes, made and undone, never count as a change made another
//! way, and a change made another way, at any time, is never noted over.
//! A folder that cannot be read is noted as such, and its move's undo is
//! then refused.

use super::change::Folder;
use super::journal::{Change, Did, Journal, Left};
use super::noted::{contents, Noted};
use super::walk::open_dir;
use super::EngineFiles;

fn under(path: &str, root: &str) -> bool {
    path != root && path.starts_with(&format!("{root}/"))
}

/// Where change `i`'s moved folder `to` is now: later moves in its folder
/// whose `from` is that place or a folder above it carried it along.
pub(super) fn now_at(changes: &[Change], i: usize, to: &str) -> String {
    let mut place = to.to_owned();
    for later in &changes[i + 1..] {
        if later.folder != changes[i].folder {
            continue;
        }
        if let Did::Moved { from, to, .. } = &later.did {
            if place == *from {
                place = to.clone();
            } else if under(&place, from) {
                place = format!("{to}{}", &place[from.len()..]);
            }
        }
    }
    place
}

/// The moves whose folders hold a place about to change, and what each
/// held just before.
pub(super) struct Watch(Vec<(usize, Option<Noted>)>);

impl EngineFiles {
    /// What the folder that `change` moved, now at `place`, holds.
    pub(super) fn held_now(&self, f: &Folder, change: &Change, place: &str) -> Option<Noted> {
        let (dir, name) = self.parent(f, &change.place(place), place, None).ok()?;
        open_dir(&dir, &name).ok().as_ref().and_then(contents)
    }

    /// Before a change or an undo on `roots` in `folder`: the moves among
    /// the first `end` changes whose folder, where it is now, holds one of
    /// them, and what each folder holds now.
    pub(super) fn watch(
        &self,
        journal: &Journal,
        end: usize,
        f: &Folder,
        (folder, roots): (&str, &[String]),
    ) -> Watch {
        let all = &journal.changes;
        let moves = all[..end].iter().enumerate();
        let inside = moves.filter_map(|(i, c)| match &c.did {
            Did::Moved {
                to,
                held: Left::Folder(Some(_)),
                ..
            } if !c.forgotten && c.folder == folder => {
                let place = now_at(all, i, to);
                let inside = roots.iter().any(|r| under(r, &place));
                inside.then(|| (i, self.held_now(f, c, &place)))
            }
            _ => None,
        });
        Watch(inside.collect())
    }

    /// Once the change or undo is made: note each folder again that held,
    /// just before, what its move noted, reading it where it is now.
    pub(super) fn watched(&self, journal: &mut Journal, f: &Folder, watch: Watch) {
        for (i, before) in watch.0 {
            let Some(c) = journal.changes.get(i) else {
                continue;
            };
            let Did::Moved {
                to,
                held: Left::Folder(Some(noted)),
                ..
            } = &c.did
            else {
                continue;
            };
            if before.as_ref() != Some(noted) {
                continue;
            }
            let place = now_at(&journal.changes, i, to);
            let now = self.held_now(f, c, &place);
            if let Did::Moved { held, .. } = &mut journal.changes[i].did {
                *held = Left::Folder(now);
            }
        }
    }
}
