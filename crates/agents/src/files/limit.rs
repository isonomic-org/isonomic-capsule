// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whether a place is a file over what a change keeps for its undo, for
//! `reversible_at`: its approval says it cannot be undone, and the change
//! is then made with nothing kept (`write_with`).

use harness_core::access::{GrantAnswer, Scope};
use harness_core::{Effect, ScopeKind};
use harness_toolkit::files::Place;

use super::walk::{walk, Spot};
use super::EngineFiles;

impl EngineFiles {
    /// Whether `at` is a file over what a change keeps now, as far as the
    /// app may see it: an answer about a place it may not read is no.
    /// Asked before a change, so no check hook is called. It is a sync
    /// method that opens the folder and the file's path on disk (a few
    /// blocking opens and one metadata read), called from `reversible_at`
    /// while a call's approval is decided.
    pub(super) fn too_large_to_keep(&self, at: &Place) -> bool {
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
