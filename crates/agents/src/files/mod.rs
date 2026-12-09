// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The files kit's service over the person's real linked folders: the
//! harness's `FileSystem`. Listing, looking, reading and searching; and,
//! once the engine gives it its blob store and the system Trash
//! (`with_changes`), writing, moving, moving to the Trash, and undoing
//! each of those. Without them every folder is offered for reading only.
//!
//! Every call starts again from the person's grants: the folder must be
//! linked for the place's app now, its grant must allow the act at this
//! moment, and the folder is opened afresh as a handle that is the very
//! folder that was linked (`Permissions::folder`). A read asks
//! `Permissions::standing` (reads never ask, so a revoked folder is
//! refused at once); a change asks `Permissions::act` for its session's
//! call (changes ask first, so the call's one-use approval is taken
//! then). The path inside the folder is then walked step by step from
//! that handle (`walk`), and what the walk opened is what the call acts
//! on. A search checks the folder's link and grant again as it enters
//! each folder and before it answers, so a revoke stops it.

mod change;
pub mod guard;
mod journal;
mod limit;
mod moves;
mod put_back;
mod search;
pub mod sys;
pub mod trash;
pub mod walk;
#[cfg(test)]
mod walk_tests;
mod watch;
mod write;

use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard};

use harness_core::access::{GrantAnswer, Scope};
use harness_core::future::{ready, BoxFuture};
use harness_core::kits::files_errors as code;
use harness_core::{AppId, Effect, ScopeKind, SessionId};
use harness_toolkit::files::{ChangeId, Entry, FileSystem, FsError, FsResult, Hit, Linked, Place};
use identity::permissions::Permissions;

pub use journal::{Listed, MAX_CHANGES};
pub use search::{MAX_DEPTH, MAX_ENTRIES, MAX_HITS, MAX_TEXT};
pub use trash::Trash;
use walk::{walk, Spot, Walked};

/// The most entries one listing gives: the first by name.
pub const MAX_LISTED: usize = 100_000;

/// The largest file a change keeps for its undo. `reversible_at` answers
/// no for a larger one, so its approval says it cannot be undone, and the
/// change is made with nothing kept (`write_with`); a change told it can
/// be undone is refused if the file is larger by then.
pub const PRE_IMAGE_MAX: u64 = 16 * 1024 * 1024;

/// What a change is answered when the service has nowhere to keep what it
/// replaces.
pub const NOT_YET: &str = "Changing files in linked folders is not available here.";

type Hook = Arc<dyn Fn() + Send + Sync>;
type StepHook = Arc<dyn Fn(Step<'_>) + Send + Sync>;

/// A fixed point in a change, for tests to act at.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step<'a> {
    /// The walk looked at this step and is about to open it.
    Looked(&'a str),
    /// What a write replaces is kept.
    Kept,
    /// Half of the new content is written beside the file.
    Half,
    /// All of it is written and on disk, not yet in place.
    Written,
    /// The new content is in place.
    Placed,
    /// A move or a move to the Trash is about to be made.
    Moving,
    /// An undo checked the file a change made and is about to remove it.
    Removing,
}

/// What changing files needs: where what a change replaces is kept, the
/// system Trash, and the clock the Trash records dates by.
pub struct Changes {
    blobs: crate::EngineBlobs,
    trash: Trash,
    clock: Arc<dyn capsule_core::Clock>,
}

/// The files service over the person's linked folders. Cheap to clone.
#[derive(Clone)]
pub struct EngineFiles {
    permissions: Arc<Permissions>,
    /// Called before each check of a folder's link and grant.
    hook: Option<Hook>,
    /// Called at each fixed point of a change.
    step: Option<StepHook>,
    changes: Option<Arc<Changes>>,
    /// Every change, for its undo; held for the whole of each change.
    journal: Arc<Mutex<journal::Journal>>,
    pre_image_max: u64,
    max_changes: usize,
}

impl EngineFiles {
    pub fn new(permissions: Permissions) -> Self {
        Self {
            permissions: Arc::new(permissions),
            hook: None,
            step: None,
            changes: None,
            journal: Arc::default(),
            pre_image_max: PRE_IMAGE_MAX,
            max_changes: MAX_CHANGES,
        }
    }

    /// The same service, changing files: what a change replaces is kept in
    /// `blobs`, and trashed items go to `trash`.
    pub fn with_changes(
        mut self,
        blobs: crate::EngineBlobs,
        trash: Trash,
        clock: Arc<dyn capsule_core::Clock>,
    ) -> Self {
        let changes = Changes {
            blobs,
            trash,
            clock,
        };
        self.changes = Some(Arc::new(changes));
        self
    }

    /// The same service with another limit on what a change keeps.
    #[doc(hidden)]
    pub fn with_pre_image_max(mut self, max: u64) -> Self {
        self.pre_image_max = max;
        self
    }

    /// The same service, keeping at most `max` changes for undo.
    #[doc(hidden)]
    pub fn with_max_changes(mut self, max: usize) -> Self {
        self.max_changes = max.max(1);
        self
    }

    /// The same service, calling `hook` at each fixed point of a change.
    #[doc(hidden)]
    pub fn at_each_step(mut self, hook: impl Fn(Step<'_>) + Send + Sync + 'static) -> Self {
        self.step = Some(Arc::new(hook));
        self
    }

    fn journal(&self) -> MutexGuard<'_, journal::Journal> {
        self.journal.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep `bytes`, what a change of `by` replaces, as the app's blob.
    fn keep(&self, at: &Place, by: &ChangeId, bytes: Vec<u8>) -> FsResult<String> {
        let changes = self
            .changes
            .as_ref()
            .ok_or_else(|| FsError::new(code::READ_ONLY, NOT_YET))?;
        let (app, session) = (at.app.as_str(), by.session.as_str());
        changes.blobs.keep(app, session, bytes).map_err(|e| {
            FsError::new(
                code::TOO_LARGE,
                format!(
                    "What {} holds cannot be kept so the change can be undone: {}.",
                    at.logical(),
                    e.message
                ),
            )
        })
    }

    /// What was kept as `blob` for `app`.
    fn kept(&self, app: &AppId, blob: &str) -> Option<Vec<u8>> {
        self.changes.as_ref()?.blobs.kept(app.as_str(), blob)
    }

    /// Let go of what was kept.
    fn let_go(&self, blobs: Vec<String>) {
        if let (Some(changes), false) = (&self.changes, blobs.is_empty()) {
            changes.blobs.let_go(blobs);
        }
    }

    /// The same service, calling `hook` before each check of a folder's
    /// link and grant: tests revoke a folder at a chosen check.
    #[doc(hidden)]
    pub fn at_each_check(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.hook = Some(Arc::new(hook));
        self
    }
}

fn not_linked(at: &Place) -> FsError {
    FsError::new(
        code::NOT_LINKED,
        format!("Permission denied: {} is not a linked folder.", at.label),
    )
}

fn missing(at: &Place) -> FsError {
    FsError::new(code::NOT_FOUND, format!("Nothing is at {}.", at.logical()))
}

/// What an entry shows: a folder or not, its size, when it was changed.
#[derive(Clone, Copy, Default)]
struct Facts {
    dir: bool,
    size: u64,
    modified: Option<std::time::SystemTime>,
}

impl Facts {
    fn of(meta: &cap_std::fs::Metadata) -> Self {
        Self {
            dir: meta.is_dir(),
            size: if meta.is_file() { meta.len() } else { 0 },
            modified: meta.modified().ok().map(|t| t.into_std()),
        }
    }

    fn of_std(meta: &std::fs::Metadata) -> Self {
        Self {
            dir: meta.is_dir(),
            size: if meta.is_file() { meta.len() } else { 0 },
            modified: meta.modified().ok(),
        }
    }
}

fn entry(name: &str, facts: Facts) -> Entry {
    let since = facts.modified;
    let since = since.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Entry {
        name: name.to_owned(),
        dir: facts.dir,
        size: facts.size,
        modified: since.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
    }
}

/// Run `f` off the engine's async threads when there are any.
fn blocking<'a, T: Send + 'static>(
    f: impl FnOnce() -> FsResult<T> + Send + 'static,
) -> BoxFuture<'a, FsResult<T>> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Box::pin(async move {
            match handle.spawn_blocking(f).await {
                Ok(done) => done,
                Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
                Err(_) => Err(FsError::new(code::NOT_FOUND, "The call was stopped.")),
            }
        }),
        Err(_) => ready(f()),
    }
}

impl EngineFiles {
    /// The folder `at` is in, if it is linked for the app now.
    fn linked_now(&self, at: &Place) -> FsResult<identity::permissions::Linked> {
        if let Some(hook) = &self.hook {
            hook();
        }
        let linked = self.permissions.linked(at.app.as_str());
        let folder = linked.into_iter().find(|f| f.id == at.folder);
        folder.ok_or_else(|| not_linked(at))
    }

    /// The folder `at` is in, if it is linked for the app now and its read
    /// grant allows a read at this moment. A read is outside any session's
    /// call, so it is the standing grant's answer alone.
    fn allowed(&self, at: &Place) -> FsResult<identity::permissions::Linked> {
        let folder = self.linked_now(at)?;
        let scope = Scope {
            kind: ScopeKind::Folder,
            id: folder.id.clone(),
            label: folder.name.clone(),
        };
        let read = Effect::ReadsPrivateData;
        match self.permissions.standing(&at.app, &read, &scope) {
            GrantAnswer::Allow => Ok(folder),
            _ => Err(not_linked(at)),
        }
    }

    /// The folder `at` is in, if it may be read now: linked for the app,
    /// its read grant allowing it at this moment, and opened afresh. Then
    /// the walk to `at.path`.
    fn walked(&self, at: &Place) -> FsResult<Walked> {
        let app = at.app.as_str();
        let folder = self.allowed(at)?;
        let root = self.permissions.folder(app, &at.folder).ok_or_else(|| {
            FsError::new(
                code::NOT_FOUND,
                format!("{} cannot be reached now.", folder.name),
            )
        })?;
        walk(&root, &folder.path, at, &|_| {})
    }

    fn stat_now(&self, at: &Place) -> FsResult<Option<Entry>> {
        let name = at.name();
        Ok(match self.walked(at)?.spot {
            Spot::Missing => None,
            Spot::Dir(dir) => {
                let facts = dir.dir_metadata().map(|m| Facts::of(&m));
                Some(entry(
                    name,
                    Facts {
                        dir: true,
                        ..facts.unwrap_or_default()
                    },
                ))
            }
            Spot::File(file) => {
                let facts = file.metadata().map(|m| Facts::of_std(&m));
                Some(entry(name, facts.unwrap_or_default()))
            }
            Spot::Other => Some(entry(name, Facts::default())),
        })
    }

    fn list_now(&self, at: &Place) -> FsResult<Vec<Entry>> {
        let dir = match self.walked(at)?.spot {
            Spot::Dir(dir) => dir,
            Spot::Missing => return Err(missing(at)),
            _ => {
                return Err(FsError::new(
                    code::NOT_FOUND,
                    format!("{} is a file, not a folder.", at.logical()),
                ))
            }
        };
        let read = dir.entries().map_err(|e| {
            FsError::new(
                code::NOT_FOUND,
                format!("{} cannot be listed: {e}.", at.logical()),
            )
        })?;
        // The first names in order, however many there are: the largest
        // kept goes whenever one more would be too many.
        let mut first = std::collections::BinaryHeap::new();
        for e in read.filter_map(Result::ok) {
            first.push(e.file_name());
            if first.len() > MAX_LISTED {
                first.pop();
            }
        }
        let out = first.into_sorted_vec().into_iter().map(|name| {
            let facts = dir.symlink_metadata(&name).map(|m| Facts::of(&m));
            entry(&walk::shown(&name), facts.unwrap_or_default())
        });
        let mut out: Vec<Entry> = out.collect();
        // Names shown in their lossy form may sort differently.
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    fn read_now(&self, at: &Place, max: usize) -> FsResult<String> {
        let mut file = match self.walked(at)?.spot {
            Spot::File(file) => file,
            Spot::Missing => return Err(missing(at)),
            Spot::Dir(_) => {
                return Err(FsError::new(
                    code::NOT_TEXT,
                    format!("{} is a folder.", at.logical()),
                ))
            }
            Spot::Other => {
                return Err(FsError::new(
                    code::NOT_TEXT,
                    format!("{} is not a text file.", at.logical()),
                ))
            }
        };
        let too_large = |len: u64| {
            FsError::new(
                code::TOO_LARGE,
                format!("{} is {len} bytes; the limit is {max}.", at.logical()),
            )
        };
        let len = file.metadata().map_or(0, |m| m.len());
        if len > max as u64 {
            return Err(too_large(len));
        }
        // The file may grow after its size was read: never more than the
        // limit and one byte is read.
        let mut bytes = Vec::new();
        let limit = (max as u64).saturating_add(1);
        (&mut file)
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|e| missing_or(at, &e))?;
        if bytes.len() > max {
            return Err(too_large(bytes.len() as u64));
        }
        let not_text = || {
            FsError::new(
                code::NOT_TEXT,
                format!("{} is not a text file.", at.logical()),
            )
        };
        if bytes.contains(&0) {
            return Err(not_text());
        }
        String::from_utf8(bytes).map_err(|_| not_text())
    }

    fn search_now(&self, at: &Place, query: &str, text: bool) -> FsResult<Vec<Hit>> {
        let walked = self.walked(at)?;
        match walked.spot {
            Spot::Dir(dir) => {
                let still = || self.allowed(at).is_ok();
                search::search(&dir, at, &walked.real, (query, text), &still)
                    .ok_or_else(|| not_linked(at))
            }
            Spot::Missing => Err(missing(at)),
            _ => Err(FsError::new(
                code::NOT_FOUND,
                format!("{} is a file; search a folder.", at.logical()),
            )),
        }
    }
}

fn missing_or(at: &Place, e: &std::io::Error) -> FsError {
    FsError::new(
        code::NOT_FOUND,
        format!("{} could not be read: {e}.", at.logical()),
    )
}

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
        by: &'a ChangeId,
    ) -> BoxFuture<'a, FsResult<()>> {
        let (me, at, text, by) = (self.clone(), at.clone(), text.to_owned(), by.clone());
        blocking(move || me.write_now(&at, &text, append, &by, true))
    }

    /// A write told its call's answer: with `keep` false, a file over
    /// [`PRE_IMAGE_MAX`] is changed with nothing kept, and the change
    /// cannot be undone.
    fn write_with<'a>(
        &'a self,
        at: &'a Place,
        text: &'a str,
        append: bool,
        by: &'a ChangeId,
        keep: bool,
    ) -> BoxFuture<'a, FsResult<()>> {
        let (me, at, text, by) = (self.clone(), at.clone(), text.to_owned(), by.clone());
        blocking(move || me.write_now(&at, &text, append, &by, keep))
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

    fn undo<'a>(&'a self, app: &'a AppId, by: &'a ChangeId) -> BoxFuture<'a, FsResult<()>> {
        let (me, app, by) = (self.clone(), app.clone(), by.clone());
        blocking(move || me.undo_now(&app, &by))
    }

    /// Changes can be undone where the folder is linked for changes; see
    /// `reversible_at` for a file too large to keep.
    fn reversible(&self, _folder: &str) -> bool {
        self.changes.is_some()
    }

    /// Not at a file over [`PRE_IMAGE_MAX`] as it is now; elsewhere, the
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
