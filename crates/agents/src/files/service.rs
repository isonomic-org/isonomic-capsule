// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The harness's `FileSystem` over [`EngineFiles`]: each call runs on a
//! blocking thread when there is a runtime.

use harness_core::future::BoxFuture;
use harness_core::{AppId, SessionId};
use harness_toolkit::files::{Change, ChangeId, Entry, FileSystem, FsResult, Hit, Linked, Place};

use super::{blocking, EngineFiles};

impl FileSystem for EngineFiles {
    fn linked(&self, app: &AppId) -> Vec<Linked> {
        let linked = self.permissions.linked(app.as_str()).into_iter();
        let changes = self.changes.is_some();
        linked
            .map(|f| Linked {
                id: f.id,
                label: f.name,
                read_only: !(changes && f.writable),
            })
            .collect()
    }

    fn stat<'a>(&'a self, at: &'a Place) -> BoxFuture<'a, FsResult<Option<Entry>>> {
        let (me, at) = (self.clone(), at.clone());
        blocking(move || me.stat_now(&at))
    }

    fn list<'a>(&'a self, at: &'a Place) -> BoxFuture<'a, FsResult<Vec<Entry>>> {
        let (me, at) = (self.clone(), at.clone());
        blocking(move || me.list_now(&at))
    }

    fn read<'a>(&'a self, at: &'a Place, max: usize) -> BoxFuture<'a, FsResult<String>> {
        let (me, at) = (self.clone(), at.clone());
        blocking(move || me.read_now(&at, max))
    }

    fn search<'a>(
        &'a self,
        at: &'a Place,
        query: &'a str,
        text: bool,
    ) -> BoxFuture<'a, FsResult<Vec<Hit>>> {
        let (me, at, query) = (self.clone(), at.clone(), query.to_owned());
        blocking(move || me.search_now(&at, &query, text))
    }

    fn write<'a>(
        &'a self,
        at: &'a Place,
        text: &'a str,
        append: bool,
        expect: Option<&'a str>,
        by: &'a ChangeId,
    ) -> BoxFuture<'a, FsResult<()>> {
        self.write_with(at, text, append, expect, by, true)
    }

    /// A write told its call's answer: with `keep` false, a file over
    /// [`PRE_IMAGE_MAX`](super::PRE_IMAGE_MAX) is changed with nothing kept, and the change
    /// cannot be undone.
    fn write_with<'a>(
        &'a self,
        at: &'a Place,
        text: &'a str,
        append: bool,
        expect: Option<&'a str>,
        by: &'a ChangeId,
        keep: bool,
    ) -> BoxFuture<'a, FsResult<()>> {
        let (me, at, text, by) = (self.clone(), at.clone(), text.to_owned(), by.clone());
        let expect = expect.map(str::to_owned);
        blocking(move || me.write_now(&at, &text, (append, expect.as_deref()), &by, keep))
    }

    /// A move keeps no content: made and undone the same whatever the
    /// call was told.
    fn rename_with<'a>(
        &'a self,
        from: &'a Place,
        to: &'a Place,
        by: &'a ChangeId,
        _keep: bool,
    ) -> BoxFuture<'a, FsResult<()>> {
        self.rename(from, to, by)
    }

    fn rename<'a>(
        &'a self,
        from: &'a Place,
        to: &'a Place,
        by: &'a ChangeId,
    ) -> BoxFuture<'a, FsResult<()>> {
        let (me, from, to, by) = (self.clone(), from.clone(), to.clone(), by.clone());
        blocking(move || me.rename_now(&from, &to, &by))
    }

    fn trash<'a>(&'a self, at: &'a Place, by: &'a ChangeId) -> BoxFuture<'a, FsResult<()>> {
        let (me, at, by) = (self.clone(), at.clone(), by.clone());
        blocking(move || me.trash_now(&at, &by))
    }

    /// A move to the Trash keeps no content either, as `rename_with`.
    fn trash_with<'a>(
        &'a self,
        at: &'a Place,
        by: &'a ChangeId,
        _keep: bool,
    ) -> BoxFuture<'a, FsResult<()>> {
        self.trash(at, by)
    }

    fn changes<'a>(
        &'a self,
        app: &'a AppId,
        session: &'a SessionId,
        max: usize,
    ) -> BoxFuture<'a, Vec<Change>> {
        let (me, app, session) = (self.clone(), app.clone(), session.clone());
        let listed = blocking(move || Ok(me.listed_now(&app, &session, max)));
        // A list that could not be made offers nothing to undo.
        Box::pin(async move { listed.await.unwrap_or_default() })
    }

    fn undo<'a>(&'a self, app: &'a AppId, by: &'a ChangeId) -> BoxFuture<'a, FsResult<()>> {
        self.undo_with(app, by, false)
    }

    /// An undo told whether the person confirmed it may overwrite what
    /// was changed outside the engine since: with `overwrite`, what is in
    /// the way goes to the Trash, and the undo is noted
    /// ([`overwritten`](EngineFiles::overwritten)).
    fn undo_with<'a>(
        &'a self,
        app: &'a AppId,
        by: &'a ChangeId,
        overwrite: bool,
    ) -> BoxFuture<'a, FsResult<()>> {
        let (me, app, by) = (self.clone(), app.clone(), by.clone());
        blocking(move || me.undo_now(&app, &by, overwrite))
    }

    /// Changes can be undone where the folder is linked for changes; see
    /// `reversible_at` for a file too large to keep.
    fn reversible(&self, _folder: &str) -> bool {
        self.changes.is_some()
    }

    /// Not at a file over [`PRE_IMAGE_MAX`](super::PRE_IMAGE_MAX) as it is now; elsewhere, the
    /// folder's answer. Asked per place, not per act: a move or a move to
    /// the Trash of such a file is answered the same way.
    fn reversible_at(&self, at: &Place) -> bool {
        self.reversible(&at.folder) && !self.too_large_to_keep(at)
    }

    fn forget<'a>(&'a self, sessions: &'a [SessionId]) -> BoxFuture<'a, FsResult<()>> {
        let (me, sessions) = (self.clone(), sessions.to_vec());
        blocking(move || me.forget_now(&sessions))
    }
}
