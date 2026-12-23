// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Writes. A write keeps what was there in the blob store first, tied to
//! its call, then writes the new content to a temporary file beside it
//! and renames that over the old name in one step: whatever stops the
//! engine, the name holds the old content or the new.
//!
//! Each write is told its call's own answer to `reversible_at` (`keep`).
//! Told it can be undone, it keeps what it replaces, or is refused with
//! `files.too_large` when that is over the kept limit now (the file grew
//! since the answer). Told it cannot, a file over the limit is changed
//! with nothing kept: the temporary file and the rename as always, an
//! append copying the old file into the temporary one as it reads it,
//! never holding it whole. Such a change is recorded as one that cannot
//! be undone ([`Did::Unkept`]).

use std::io::{Read as _, Seek as _, Write as _};
use std::os::unix::fs::MetadataExt as _;

use cap_std::fs::Dir;
use harness_core::kits::files_errors as code;
use harness_toolkit::files::{ChangeId, FsError, FsResult, Place};

use super::change::{changed, failed, not_as_read, protected, sha};
use super::guard;
use super::journal::{Before, Change, Did};
use super::sys::{self, id_at, Id};
use super::walk::open_file;
use super::{EngineFiles, Step};

/// What is at a name before a write.
enum Old {
    /// A file within the kept limit: its content, read whole.
    Kept { id: Id, bytes: Vec<u8>, mode: u32 },
    /// A file over it, for a change told it cannot be undone: still open,
    /// never read whole.
    Large {
        id: Id,
        file: std::fs::File,
        mode: u32,
    },
}

impl Old {
    fn id(&self) -> &Id {
        match self {
            Old::Kept { id, .. } | Old::Large { id, .. } => id,
        }
    }

    fn mode(&self) -> u32 {
        match self {
            Old::Kept { mode, .. } | Old::Large { mode, .. } => *mode,
        }
    }
}

/// Whether the file before a write holds exactly `expect`.
fn holds(old: Option<&Old>, expect: &[u8]) -> std::io::Result<bool> {
    Ok(match old {
        None => false,
        Some(Old::Kept { bytes, .. }) => bytes == expect,
        Some(Old::Large { file, .. }) => {
            let mut file = file;
            let mut bytes = Vec::new();
            file.rewind()?;
            let limit = (expect.len() as u64).saturating_add(1);
            file.take(limit).read_to_end(&mut bytes)?;
            file.rewind()?;
            bytes == expect
        }
    })
}

/// What a write did, for its record.
enum Wrote {
    /// What it replaced was kept (none: it made the file), and the digest
    /// of what it wrote.
    Kept(Option<Before>, [u8; 32]),
    /// Nothing was kept.
    Unkept,
}

impl EngineFiles {
    pub(super) fn write_now(
        &self,
        at: &Place,
        text: &str,
        (append, expect): (bool, Option<&str>),
        by: &ChangeId,
        keep: bool,
    ) -> FsResult<()> {
        let mut journal = self.journal();
        let f = self.changeable(at, by)?;
        let (real, _) = self.target(&f, at)?;
        let end = journal.changes.len();
        let watch = self.watch(&journal, end, &f, (&at.folder, std::slice::from_ref(&real)));
        let mut made = Vec::new();
        let (dir, name) = self.parent(&f, at, &real, Some(&mut made))?;
        match self.write_in(at, (&dir, &name), (text, append, expect), by, keep) {
            Ok(wrote) => {
                self.watched(&mut journal, &f, watch);
                let did = match wrote {
                    Wrote::Kept(before, after) => Did::Wrote {
                        path: real.clone(),
                        before,
                        after,
                    },
                    Wrote::Unkept => Did::Unkept { path: real.clone() },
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
    fn before(&self, at: &Place, dir: &Dir, name: &str, keep: bool) -> FsResult<Option<Old>> {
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
        // The permission bits only: a rewritten file never keeps a
        // set-user-id or set-group-id bit.
        let mode = meta.mode() & 0o777;
        let max = self.pre_image_max;
        let too_large = |len: u64| {
            FsError::new(
                code::TOO_LARGE,
                format!(
                    "{} is {len} bytes, over the {max} bytes that are kept so a change can be undone.",
                    at.logical()
                ),
            )
        };
        let large = |file| Ok(Some(Old::Large { id, file, mode }));
        if meta.len() > max {
            return if keep {
                Err(too_large(meta.len()))
            } else {
                large(file)
            };
        }
        let mut bytes = Vec::new();
        let read = (&file).take(max.saturating_add(1)).read_to_end(&mut bytes);
        read.map_err(|e| failed(at, &e))?;
        if bytes.len() as u64 > max {
            return if keep {
                Err(too_large(bytes.len() as u64))
            } else {
                large(file)
            };
        }
        Ok(Some(Old::Kept { id, bytes, mode }))
    }

    /// The new content, written to `temp` in `dir`: for an append to a file
    /// over the limit, the old file copied as it is read, then `text`.
    fn write_temp(
        &self,
        (dir, temp): (&Dir, &str),
        old: &Option<Old>,
        (text, append): (&str, bool),
    ) -> std::io::Result<Option<[u8; 32]>> {
        let mode = old.as_ref().map(Old::mode);
        let half = || self.step(Step::Half);
        let large = match old {
            Some(Old::Large { file, .. }) => file,
            Some(Old::Kept { bytes, .. }) => {
                let mut new = if append { bytes.clone() } else { Vec::new() };
                new.extend_from_slice(text.as_bytes());
                sys::write_new(dir, temp, mode, &new, &half)?;
                return Ok(Some(sha(&new)));
            }
            None => {
                sys::write_new(dir, temp, mode, text.as_bytes(), &half)?;
                return Ok(Some(sha(text.as_bytes())));
            }
        };
        if !append {
            sys::write_new(dir, temp, mode, text.as_bytes(), &half)?;
            return Ok(None);
        }
        // Made empty with the old file's mode, then filled.
        sys::write_new(dir, temp, mode, &[], &|| {})?;
        let filled = (|| {
            let mut out = sys::open_append(dir, temp)?;
            let mut from = large;
            from.rewind()?;
            std::io::copy(&mut from, &mut out)?;
            half();
            out.write_all(text.as_bytes())?;
            out.sync_all()
        })();
        if let Err(e) = filled {
            let _ = sys::unlink_at(dir, temp, false);
            return Err(e);
        }
        Ok(None)
    }

    /// Write in the held folder: keep, write beside, rename over.
    fn write_in(
        &self,
        at: &Place,
        (dir, name): (&Dir, &str),
        (text, append, expect): (&str, bool, Option<&str>),
        by: &ChangeId,
        keep: bool,
    ) -> FsResult<Wrote> {
        let old = self.before(at, dir, name, keep)?;
        // A write of what the caller read: the file must still hold exactly
        // that, or nothing is kept and nothing changes.
        if let Some(expect) = expect {
            if !holds(old.as_ref(), expect.as_bytes()).map_err(|e| failed(at, &e))? {
                return Err(not_as_read(at));
            }
        }
        // Persist, then change: what was there is kept before anything
        // in the folder changes.
        let before = match &old {
            Some(Old::Kept { bytes, mode, .. }) => Some(Before {
                blob: self.keep(at, by, bytes.clone())?,
                mode: *mode,
            }),
            _ => None,
        };
        let let_go = |e: FsError| {
            if let Some(b) = &before {
                self.let_go(vec![b.blob.clone()]);
            }
            e
        };
        self.step(Step::Kept);
        let temp = sys::temp_name(name);
        let after = self
            .write_temp((dir, &temp), &old, (text, append))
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
            // The very file looked at, untouched since: an append by
            // another program meanwhile would otherwise be lost.
            (Ok(Some(now)), Some(old)) if now.unchanged(old.id()) && !now.link => {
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
        Ok(match after {
            Some(after) => Wrote::Kept(before, after),
            None => Wrote::Unkept,
        })
    }
}
