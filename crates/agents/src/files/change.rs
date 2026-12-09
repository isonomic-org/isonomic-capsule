// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What every change starts from, and writes. A change is checked against
//! the person's grants at the moment it acts (`Permissions::act`: writes
//! ask first, so the call's one-use approval is taken then), its place is
//! walked from the folder's handle (`walk`, links resolved inside the
//! folder only), and then every step of the real path is opened again
//! from that handle, one name at a time, following no link: what the
//! change acts on is the folder it holds, and a step swapped for a link
//! meanwhile is refused, never followed.
//!
//! A write keeps what was there in the blob store first, tied to its
//! call (a file over [`super::PRE_IMAGE_MAX`] is not kept, and its change
//! cannot be undone, if it was asked about as such: `asked`), then writes
//! the new content to a temporary file beside it and renames that over
//! the old name in one step: whatever stops the engine, the name holds
//! the old content or the new.

use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::sync::Arc;

use cap_std::fs::Dir;
use harness_core::access::{GrantAnswer, Scope};
use harness_core::kits::files_errors as code;
use harness_core::{Effect, ScopeKind};
use harness_toolkit::files::{ChangeId, FsError, FsResult, Place};
use identity::permissions::Linked;
use sha2::{Digest, Sha256};

use super::guard;
use super::journal::{Before, Change, Did};
use super::sys::{self, id_at, Id};
use super::walk::{self, dir_id, open_dir, open_file, Spot};
use super::{EngineFiles, Step};

pub(super) fn protected(at: &Place) -> FsError {
    FsError::new(
        code::PROTECTED,
        format!("{} is not changed by these tools.", at.logical()),
    )
}

/// The place changed while the change was being made.
pub(super) fn changed(at: &Place) -> FsError {
    FsError::new(
        code::NOT_FOUND,
        format!(
            "{} changed while it was being changed; nothing was changed.",
            at.logical()
        ),
    )
}

pub(super) fn failed(at: &Place, e: &std::io::Error) -> FsError {
    FsError::new(
        code::NOT_FOUND,
        format!("{} could not be changed: {e}.", at.logical()),
    )
}

pub(super) fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// `real` split into the folder it is in and its name.
pub(super) fn split(real: &str) -> (&str, &str) {
    real.rsplit_once('/').unwrap_or(("", real))
}

pub(super) fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// A folder the change may act in: linked for the app, held open.
pub(super) struct Folder {
    pub linked: Linked,
    pub root: Arc<Dir>,
}

impl EngineFiles {
    /// The folder `at` is in, if `by` may change it now: linked for the
    /// app, linked for changes, its handle opened afresh, and the grant's
    /// answer at this moment an allow (on "ask first", the call's one-use
    /// approval, taken now).
    pub(super) fn changeable(&self, at: &Place, by: &ChangeId) -> FsResult<Folder> {
        let folder = self.linked_now(at)?;
        if !folder.writable || self.changes.is_none() {
            return Err(FsError::new(
                code::READ_ONLY,
                format!("{} is linked for reading only.", at.label),
            ));
        }
        let scope = Scope {
            kind: ScopeKind::Folder,
            id: folder.id.clone(),
            label: folder.name.clone(),
        };
        let write = Effect::ModifiesData;
        match self
            .permissions
            .act(&at.app, &by.session, &write, &scope, &by.call)
        {
            GrantAnswer::Allow => {}
            GrantAnswer::Ask => {
                return Err(FsError::new(
                    "grant.revoked",
                    format!("This change in {} was not approved.", at.label),
                ))
            }
            GrantAnswer::Deny(why) => return Err(FsError::new("grant.revoked", why)),
        }
        self.opened(at, folder)
    }

    /// The folder linked for the app now, with its handle.
    pub(super) fn opened(&self, at: &Place, linked: Linked) -> FsResult<Folder> {
        let root = self.permissions.folder(at.app.as_str(), &at.folder);
        let root = root.ok_or_else(|| {
            FsError::new(
                code::NOT_FOUND,
                format!("{} cannot be reached now.", linked.name),
            )
        })?;
        Ok(Folder { linked, root })
    }

    pub(super) fn step(&self, step: Step<'_>) {
        if let Some(hook) = &self.step {
            hook(step);
        }
    }

    /// The real path inside the folder that `at` names, links resolved,
    /// and whether something is there. Refused if it is protected.
    pub(super) fn target(&self, f: &Folder, at: &Place) -> FsResult<(String, bool)> {
        if at.path.is_empty() || at.protected() || guard::path_named(&at.path) {
            return Err(protected(at));
        }
        let between = |name: &str| self.step(Step::Looked(name));
        let walked = walk::walk(&f.root, &f.linked.path, at, &between)?;
        let (real, there) = match walked.spot {
            Spot::Missing => {
                let mut real = walked.real;
                for step in walked.rest {
                    match step.as_str() {
                        "." => {}
                        ".." => return Err(walk_missing(at)),
                        _ => real = join(&real, &step),
                    }
                }
                (real, false)
            }
            _ => (walked.real, true),
        };
        if real.is_empty() || guard::path_named(&real) {
            return Err(protected(at));
        }
        Ok((real, there))
    }

    /// The real path of what `at` names itself, and whether something is
    /// there: the folder part walked as [`Self::target`] walks it, links
    /// inside the folder followed, and the last name taken as written, so
    /// a link there is the link, not what it names. For moves and the
    /// Trash: a link is moved or trashed as itself.
    pub(super) fn named(&self, f: &Folder, at: &Place) -> FsResult<(String, bool)> {
        let steps: Vec<&str> = at.path.split('/').filter(|s| !s.is_empty()).collect();
        let Some((last, dir)) = steps.split_last() else {
            return Err(protected(at));
        };
        if matches!(*last, "." | "..") || at.path.ends_with('/') {
            return self.target(f, at);
        }
        if at.protected() || guard::path_named(&at.path) {
            return Err(protected(at));
        }
        let folder = Place {
            path: dir.join("/"),
            ..at.clone()
        };
        let between = |name: &str| self.step(Step::Looked(name));
        let walked = walk::walk(&f.root, &f.linked.path, &folder, &between)?;
        let (real, there) = match walked.spot {
            Spot::Dir(held) => {
                let real = join(&walked.real, last);
                let there = id_at(&held, last).map_err(|e| failed(at, &e))?;
                (real, there.is_some())
            }
            Spot::Missing => {
                let mut real = walked.real;
                for step in walked.rest.iter().map(String::as_str).chain([*last]) {
                    match step {
                        "." => {}
                        ".." => return Err(walk_missing(at)),
                        _ => real = join(&real, step),
                    }
                }
                (real, false)
            }
            _ => {
                return Err(FsError::new(
                    code::NOT_FOUND,
                    format!("{} is inside a file, not a folder.", at.logical()),
                ))
            }
        };
        if guard::path_named(&real) {
            return Err(protected(at));
        }
        Ok((real, there))
    }

    /// The folder `real` is in, opened from the folder's handle one name
    /// at a time without following a link, and the name. With `made`, the
    /// missing folders on the way are made and recorded there.
    pub(super) fn parent(
        &self,
        f: &Folder,
        at: &Place,
        real: &str,
        mut made: Option<&mut Vec<String>>,
    ) -> FsResult<(Dir, String)> {
        let (dir, name) = split(real);
        let mut here = f.root.try_clone().map_err(|e| failed(at, &e))?;
        let mut so_far = String::new();
        for step in dir.split('/').filter(|s| !s.is_empty()) {
            so_far = join(&so_far, step);
            let id = id_at(&here, step).map_err(|e| failed(at, &e))?;
            match (id, made.as_deref_mut()) {
                (Some(id), _) if id.dir && !id.link => {}
                (Some(_), _) => return Err(changed(at)),
                (None, Some(made)) => {
                    sys::mkdir_at(&here, step).map_err(|e| failed(at, &e))?;
                    // The new folder's name reaches the disk before
                    // anything is placed in it.
                    sys::sync_dir(&here).map_err(|e| failed(at, &e))?;
                    made.push(so_far.clone());
                }
                (None, None) => return Err(changed(at)),
            }
            let next = open_dir(&here, step).map_err(|_| changed(at))?;
            let opened = dir_id(&next).map_err(|e| failed(at, &e))?;
            if walk::is_vcs(&here, opened) {
                return Err(protected(at));
            }
            here = next;
        }
        Ok((here, name.to_owned()))
    }

    /// Remove the folders a change made, deepest first, while empty.
    pub(super) fn unmake(&self, f: &Folder, at: &Place, made: &[String]) {
        for path in made.iter().rev() {
            if let Ok((dir, name)) = self.parent(f, at, path, None) {
                let _ = sys::unlink_at(&dir, &name, true);
            }
        }
    }

    pub(super) fn write_now(
        &self,
        at: &Place,
        text: &str,
        (append, asked): (bool, bool),
        by: &ChangeId,
    ) -> FsResult<()> {
        let mut journal = self.journal();
        let f = self.changeable(at, by)?;
        let (real, _) = self.target(&f, at)?;
        let mut made = Vec::new();
        let (dir, name) = self.parent(&f, at, &real, Some(&mut made))?;
        match self.write_in(at, (&dir, &name), (text, append, asked), by) {
            Ok(wrote) => {
                let path = real.clone();
                let did = match wrote {
                    Some((before, after)) => Did::Wrote {
                        path,
                        before,
                        after,
                    },
                    None => Did::Unkept { path },
                };
                let change = Change::new(at, by, vec![real], did, made);
                self.record(&mut journal, change);
                Ok(())
            }
            Err(e) => {
                self.unmake(&f, at, &made);
                Err(e)
            }
        }
    }

    /// What is at `name` in `dir` before a write: its id, content and mode.
    /// A file over what is kept is taken unkept only when the change was
    /// `asked` about as one that cannot be undone.
    fn before(
        &self,
        at: &Place,
        (dir, name): (&Dir, &str),
        asked: bool,
    ) -> FsResult<Option<(Id, Old, u32)>> {
        let Some(id) = id_at(dir, name).map_err(|e| failed(at, &e))? else {
            return Ok(None);
        };
        if id.dir {
            return Err(FsError::new(
                code::EXISTS,
                format!("{} is a folder.", at.logical()),
            ));
        }
        if id.link {
            return Err(changed(at));
        }
        let file = open_file(dir, name).map_err(|_| changed(at))?;
        let Some(file) = file else {
            return Err(FsError::new(
                code::NOT_TEXT,
                format!("{} is not a text file.", at.logical()),
            ));
        };
        let meta = file.metadata().map_err(|e| failed(at, &e))?;
        let opened = Id {
            dev: meta.dev(),
            ino: meta.ino(),
            dir: false,
            link: false,
            changed: (meta.mtime(), meta.mtime_nsec(), meta.len()),
        };
        if !opened.same(&id) {
            return Err(changed(at));
        }
        if guard::same_as_protected(dir, &opened) {
            return Err(protected(at));
        }
        let max = self.pre_image_max;
        // Over the limit, when the change was said to be one that can be
        // undone: it grew since it was asked about, or was not looked at.
        let too_large = |len: u64| {
            FsError::new(
                code::TOO_LARGE,
                format!(
                    "{} is {len} bytes, over the {max} bytes that are kept so a change can be undone, and this change was asked about as one that can be undone; nothing was changed.",
                    at.logical()
                ),
            )
        };
        // The permission bits only: a rewritten file never keeps a
        // set-user-id or set-group-id bit.
        let mode = meta.mode() & 0o777;
        if meta.len() > max {
            if !asked {
                return Err(too_large(meta.len()));
            }
            return Ok(Some((id, Old::Unkept(file), mode)));
        }
        let mut bytes = Vec::new();
        let read = file.take(max.saturating_add(1)).read_to_end(&mut bytes);
        read.map_err(|e| failed(at, &e))?;
        if bytes.len() as u64 > max {
            return Err(too_large(bytes.len() as u64));
        }
        Ok(Some((id, Old::Kept(bytes), mode)))
    }

    /// Write in the held folder: keep, write beside, rename over. What
    /// was there and the digest of what was written, for the undo; `None`
    /// when what was there was too large to keep.
    fn write_in(
        &self,
        at: &Place,
        (dir, name): (&Dir, &str),
        (text, append, asked): (&str, bool, bool),
        by: &ChangeId,
    ) -> FsResult<Option<(Option<Before>, [u8; 32])>> {
        let mut old = self.before(at, (dir, name), asked)?;
        let mut new = match (&old, append) {
            (Some((_, Old::Kept(bytes), _)), true) => bytes.clone(),
            _ => Vec::new(),
        };
        new.extend_from_slice(text.as_bytes());
        // Persist, then change: what was there is kept before anything
        // in the folder changes.
        let before = match &old {
            Some((_, Old::Kept(bytes), mode)) => Some(Before {
                blob: self.keep(at, by, bytes.clone())?,
                mode: *mode,
            }),
            _ => None,
        };
        let unkept = matches!(old, Some((_, Old::Unkept(_), _)));
        let let_go = |e: FsError| {
            if let Some(b) = &before {
                self.let_go(vec![b.blob.clone()]);
            }
            e
        };
        self.step(Step::Kept);
        let temp = sys::temp_name(name);
        let mode = old.as_ref().map(|(_, _, mode)| *mode);
        let half = || self.step(Step::Half);
        // A file too large to keep is copied, never held in memory.
        let first: Option<&mut dyn std::io::Read> = match (&mut old, append) {
            (Some((_, Old::Unkept(file), _)), true) => Some(file),
            _ => None,
        };
        sys::write_new_after(dir, &temp, mode, first, &new, &half)
            .map_err(|e| let_go(failed(at, &e)))?;
        self.step(Step::Written);
        let placed = match (id_at(dir, name), &old) {
            // Nothing was there: whatever is there now stays.
            (Ok(_), None) => sys::rename_at(dir, &temp, dir, name, false).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    FsError::new(
                        code::EXISTS,
                        format!("Something appeared at {}.", at.logical()),
                    )
                } else {
                    failed(at, &e)
                }
            }),
            (Ok(Some(now)), Some((id, _, _))) if now.same(id) && !now.link => {
                sys::rename_at(dir, &temp, dir, name, true).map_err(|e| failed(at, &e))
            }
            (Err(e), _) => Err(failed(at, &e)),
            _ => Err(changed(at)),
        };
        if let Err(e) = placed {
            let _ = sys::unlink_at(dir, &temp, false);
            return Err(let_go(e));
        }
        let _ = sys::sync_dir(dir);
        self.step(Step::Placed);
        // A new name the file system takes for a protected one.
        if old.is_none() {
            if let Ok(Some(id)) = id_at(dir, name) {
                if guard::same_as_protected(dir, &id) {
                    let _ = sys::unlink_at(dir, name, false);
                    return Err(protected(at));
                }
            }
        }
        Ok((!unkept).then(|| (before, sha(&new))))
    }
}

/// What was at a name before a write: its content, or, over what is kept
/// for an undo, the file held open to be copied from on an append.
enum Old {
    Kept(Vec<u8>),
    Unkept(std::fs::File),
}

fn walk_missing(at: &Place) -> FsError {
    FsError::new(code::NOT_FOUND, format!("Nothing is at {}.", at.logical()))
}
