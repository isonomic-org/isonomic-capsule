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
use super::moves::contents;
use super::walk::open_dir;
use super::EngineFiles;

fn under(path: &str, root: &str) -> bool {
    path != root && path.starts_with(&format!("{root}/"))
}

/// The moves whose folders hold a place about to change, and what each
/// held just before.
pub(super) struct Watch(Vec<(usize, Option<[u8; 32]>)>);

impl EngineFiles {
    /// What the folder `to` that `change` moved holds now.
    pub(super) fn held_now(&self, f: &Folder, change: &Change, to: &str) -> Option<[u8; 32]> {
        let (dir, name) = self.parent(f, &change.place(to), to, None).ok()?;
        open_dir(&dir, &name).ok().as_ref().and_then(contents)
    }

    /// Before a change or an undo on `roots` in `folder`: the moves among
    /// the first `end` changes whose folder holds one of them, and what
    /// each folder holds now.
    pub(super) fn watch(
        &self,
        journal: &Journal,
        end: usize,
        f: &Folder,
        (folder, roots): (&str, &[String]),
    ) -> Watch {
        let moves = journal.changes[..end].iter().enumerate();
        let inside = moves.filter_map(|(i, c)| match &c.did {
            Did::Moved {
                to,
                held: Left::Folder(Some(_)),
                ..
            } if !c.forgotten && c.folder == folder && roots.iter().any(|r| under(r, to)) => {
                Some((i, self.held_now(f, c, to)))
            }
            _ => None,
        });
        Watch(inside.collect())
    }

    /// Once the change or undo is made: note each folder again that held,
    /// just before, what its move noted.
    pub(super) fn watched(&self, journal: &mut Journal, f: &Folder, watch: Watch) {
        for (i, before) in watch.0 {
            let c = &journal.changes[i];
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
            let now = self.held_now(f, c, to);
            if let Did::Moved { held, .. } = &mut journal.changes[i].did {
                *held = Left::Folder(now);
            }
        }
    }
}
