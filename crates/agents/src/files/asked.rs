// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What `reversible_at` answered before a change. A file over what a
//! change keeps is answered no, and the place is noted; a write there
//! then goes ahead with nothing kept only if it finds that note. A file
//! that grew past the limit after it was answered yes, or one whose size
//! was not looked at (the app may not read the folder now), is refused
//! instead: the approval said the change could be undone.
//!
//! The ask carries no session, so the notes are by place: each change
//! takes the notes of the places it acts on, a yes for a place drops its
//! notes, and at most [`MAX_ASKED`] are kept, the oldest going first.

use std::collections::VecDeque;
use std::sync::MutexGuard;

use harness_core::access::{GrantAnswer, Scope};
use harness_core::{AppId, Effect, ScopeKind};
use harness_toolkit::files::Place;

use super::walk::{walk, Spot};
use super::EngineFiles;

/// The most places noted as answered no.
pub const MAX_ASKED: usize = 1_024;

/// The places answered no, oldest first: app, folder and path as asked.
#[derive(Default)]
pub struct Asked(VecDeque<(AppId, String, String)>);

fn key(at: &Place) -> (AppId, String, String) {
    (at.app.clone(), at.folder.clone(), at.path.clone())
}

impl EngineFiles {
    fn asked(&self) -> MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `reversible_at` for a folder that can be undone in: no for a file
    /// over what is kept, noted for the change that follows.
    pub(super) fn ask(&self, at: &Place) -> bool {
        let big = self.too_large_to_keep(at);
        let mut asked = self.asked();
        let place = key(at);
        if big {
            if asked.0.len() >= MAX_ASKED {
                asked.0.pop_front();
            }
            asked.0.push_back(place);
        } else {
            asked.0.retain(|k| *k != place);
        }
        !big
    }

    /// Take one note for `at`: whether it was answered no.
    pub(super) fn take_asked(&self, at: &Place) -> bool {
        let mut asked = self.asked();
        let place = key(at);
        let found = asked.0.iter().position(|k| *k == place);
        found.and_then(|i| asked.0.remove(i)).is_some()
    }

    /// Whether `at` is a file over what a change keeps now, as far as the
    /// app may see it: an answer about a place it may not read is no.
    /// Asked before a change, so no check hook is called.
    fn too_large_to_keep(&self, at: &Place) -> bool {
        let app = at.app.as_str();
        let linked = self.permissions.linked(app);
        let Some(folder) = linked.into_iter().find(|f| f.id == at.folder) else {
            return false;
        };
        let scope = Scope {
            kind: ScopeKind::Folder,
            id: folder.id.clone(),
            label: folder.name.clone(),
        };
        let read = Effect::ReadsPrivateData;
        if self.permissions.standing(&at.app, &read, &scope) != GrantAnswer::Allow {
            return false;
        }
        let Some(root) = self.permissions.folder(app, &at.folder) else {
            return false;
        };
        match walk(&root, &folder.path, at, &|_| {}).map(|w| w.spot) {
            Ok(Spot::File(file)) => file.metadata().is_ok_and(|m| m.len() > self.pre_image_max),
            _ => false,
        }
    }
}
