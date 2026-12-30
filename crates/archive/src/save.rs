// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Saving a Capsule.

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use ring::hmac;

use crate::destination::{Destination, Head, MOST_ASKED};
use crate::error::At;
use crate::index::{Entry, Index, Kind, PackEntry};
use crate::pack::{self, PieceName, PACK_TARGET, PIECE};
use crate::{contents, registry_file, ArchiveKey, Error, Quiet, Unwatched, Watch, DRAFT};

/// What a snapshot came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// Keep it: the next [`save`] needs it to notice another writer or a
    /// destination that went back.
    pub head: Head,
    pub files: usize,
    /// Bytes sent, the list included.
    pub sent: u64,
    /// Files that were not saved: sockets and the like, and names that are
    /// not text.
    pub left_out: Vec<String>,
}

/// Saves the Capsule `quiet` holds still, as the backup its id names.
/// `last` is the head of the last snapshot known here. `engine` is this
/// build's version, `now` Unix seconds.
///
/// Packs go first, then the list, then the head, so a save that is cut
/// short leaves the last snapshot as it was; the next one sends only what
/// is still missing.
pub fn save(
    quiet: &Quiet,
    key: &ArchiveKey,
    to: &dyn Destination,
    last: Option<&Head>,
    engine: &str,
    now: u64,
) -> Result<Saved, Error> {
    let backup = capsule_core::format::open(quiet.paths(), engine)?.capsule_id;
    save_watched(quiet, key, (to, &backup), last, engine, now, &Unwatched)
}

/// [`save`] as the backup `backup` names, which a Capsule restored from
/// another's goes on with, telling `watch` the bytes sent as each pack
/// goes. A save is never stopped part-way: `watch.stopped` is not asked.
pub fn save_watched(
    quiet: &Quiet,
    key: &ArchiveKey,
    (to, backup): (&dyn Destination, &str),
    last: Option<&Head>,
    engine: &str,
    now: u64,
    watch: &dyn Watch,
) -> Result<Saved, Error> {
    let root = quiet.root();
    if root.join("restore").join("adapted").exists() {
        return Err(Error::Unfinished);
    }
    let marker = capsule_core::format::open(quiet.paths(), engine)?;
    let stored = to.head(backup)?.map(|found| found.head);
    match (&stored, last) {
        (None, Some(_)) => return Err(Error::WentBack),
        (Some(theirs), Some(mine)) if theirs.number < mine.number => return Err(Error::WentBack),
        (Some(theirs), mine) if Some(theirs) != mine => {
            return Err(Error::Conflict(Box::new(theirs.clone())))
        }
        _ => {}
    }

    let mut registry = root.join(contents::REGISTRY);
    let schema = if quiet.live() {
        // Open in the engine: a copy of it whole, as it stands now.
        let copy = root.join("backup").join(contents::REGISTRY);
        registry_file::copy_live(&registry, &copy)?;
        registry = copy;
        registry_file::settle(&registry)?
    } else {
        // One that was never opened gets its tables, so every snapshot has one.
        drop(registry::Store::open(&registry)?);
        registry_file::settle(&registry)?
    };

    let mut saving = Saving {
        names: key.names(),
        key,
        to,
        packs: Vec::new(),
        known: HashMap::new(),
        next: 0,
        open: Vec::new(),
        open_bytes: 0,
        sent: 0,
        used: Vec::new(),
        watch,
        registry: registry.clone(),
    };
    if let Some(head) = stored.as_ref().filter(|h| h.epoch == key.epoch()) {
        saving.reuse(head)?;
    }
    let mut left_out = Vec::new();
    let mut entries = Vec::new();
    for part in contents::PARTS {
        saving.walk(root, part, &mut entries, &mut left_out)?;
    }
    saving.close()?;
    let packs = saving.finish(&mut entries);

    let index = Index {
        draft: DRAFT,
        capsule_format: marker.format,
        registry_schema: schema,
        made_by: engine.to_string(),
        made_on: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        made_at: now,
        entries,
        packs,
    };
    let list = index.seal(key)?;
    to.put_pack(list.id, &list.bytes)?;
    let sent = saving.sent + list.bytes.len() as u64;
    watch.moved(sent, Some(sent));
    let head = Head {
        number: stored.as_ref().map_or(1, |head| head.number + 1),
        root: list.id,
        epoch: key.epoch(),
        bytes: index.stored() + list.bytes.len() as u64,
        at: now,
    };
    to.put_head(backup, stored.as_ref(), &head)?;
    if quiet.live() {
        // Only ever a copy.
        let _ = std::fs::remove_file(&registry);
    }
    let files = index.entries.iter();
    Ok(Saved {
        files: files
            .filter(|e| matches!(e.kind, Kind::File { .. }))
            .count(),
        sent,
        left_out,
        head,
    })
}

/// Whether `head` is sealed with `key`: a snapshot this Capsule made, so a
/// save can go on from it (one whose answer was lost, say). Reads the
/// head's list.
pub fn sealed_by(key: &ArchiveKey, from: &dyn Destination, head: &Head) -> bool {
    head.epoch == key.epoch()
        && from
            .get_pack(head.root)
            .is_ok_and(|bytes| Index::open(key, head.root, bytes).is_ok())
}

struct Saving<'a> {
    key: &'a ArchiveKey,
    names: hmac::Key,
    to: &'a dyn Destination,
    /// The last snapshot's packs that are still there, then the new ones.
    packs: Vec<PackEntry>,
    /// Each piece's number, counted through all of `packs`.
    known: HashMap<PieceName, u32>,
    next: u32,
    /// The pack being filled.
    open: Vec<(PieceName, Vec<u8>)>,
    open_bytes: usize,
    sent: u64,
    /// Which pieces this snapshot needs.
    used: Vec<bool>,
    watch: &'a dyn Watch,
    /// The file saved as `registry.db`: a copy when the engine runs.
    registry: std::path::PathBuf,
}

impl Saving<'_> {
    /// Takes over the last snapshot's packs. One whose list cannot be read
    /// any more is not an obstacle: everything is sent again.
    fn reuse(&mut self, head: &Head) -> Result<(), Error> {
        let bytes = match self.to.get_pack(head.root) {
            Ok(bytes) => bytes,
            Err(crate::Refused::Missing) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let Ok(last) = Index::open(self.key, head.root, bytes) else {
            return Ok(());
        };
        for some in last.packs.chunks(MOST_ASKED) {
            let ids: Vec<_> = some.iter().map(|p| p.id).collect();
            for (pack, there) in some.iter().zip(self.to.has(&ids)?) {
                if there {
                    self.take(pack.clone())?;
                }
            }
        }
        Ok(())
    }

    fn take(&mut self, pack: PackEntry) -> Result<(), Error> {
        for piece in &pack.pieces {
            self.known.entry(piece.name).or_insert(self.next);
            self.next = self.next.checked_add(1).ok_or(Error::TooLarge)?;
            self.used.push(false);
        }
        self.packs.push(pack);
        Ok(())
    }

    /// The number a piece has or will have, sealing it if it is new.
    fn piece(&mut self, plain: &[u8]) -> Result<u32, Error> {
        let name = pack::name(&self.names, plain);
        if let Some(n) = self.known.get(&name) {
            if let Some(used) = self.used.get_mut(*n as usize) {
                *used = true;
            }
            return Ok(*n);
        }
        if self.open_bytes + plain.len() > PACK_TARGET {
            self.close()?;
        }
        let n = u32::try_from(self.open.len()).map_err(|_| Error::TooLarge)?;
        let n = self.next.checked_add(n).ok_or(Error::TooLarge)?;
        self.known.insert(name, n);
        self.open_bytes += plain.len();
        self.open.push((name, plain.to_vec()));
        // Many tiny files: the seals and the list grow with their number.
        if self.open.len() >= 8192 {
            self.close()?;
        }
        Ok(n)
    }

    /// Seals and sends the pack being filled.
    fn close(&mut self) -> Result<(), Error> {
        if self.open.is_empty() {
            return Ok(());
        }
        let sealed = pack::seal(self.key, &self.open)?;
        if self.to.has(&[sealed.id])? != [true] {
            self.to.put_pack(sealed.id, &sealed.bytes)?;
            self.sent += sealed.bytes.len() as u64;
            self.watch.moved(self.sent, None);
        }
        self.open.clear();
        self.open_bytes = 0;
        let first = self.used.len();
        self.take(PackEntry {
            id: sealed.id,
            size: sealed.bytes.len() as u64,
            pieces: sealed.pieces,
        })?;
        self.used[first..].fill(true);
        Ok(())
    }

    /// Leaves out packs nothing here uses, and counts the pieces anew.
    fn finish(&mut self, entries: &mut [Entry]) -> Vec<PackEntry> {
        let mut moved = vec![0u32; self.used.len()];
        let mut kept = Vec::new();
        let (mut old, mut new) = (0, 0);
        for pack in self.packs.drain(..) {
            let range = old..old + pack.pieces.len();
            old = range.end;
            if self.used[range.clone()].contains(&true) {
                for n in range {
                    moved[n] = new;
                    new += 1;
                }
                kept.push(pack);
            }
        }
        for entry in entries {
            if let Kind::File { pieces, .. } = &mut entry.kind {
                for n in pieces {
                    *n = moved[*n as usize];
                }
            }
        }
        kept
    }

    /// Adds `path` and, for a folder, what is in it, in order of name.
    fn walk(
        &mut self,
        root: &Path,
        path: &str,
        entries: &mut Vec<Entry>,
        left_out: &mut Vec<String>,
    ) -> Result<(), Error> {
        let full = match path {
            contents::REGISTRY => self.registry.clone(),
            _ => root.join(path),
        };
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).at(&full),
        };
        let kind = if meta.is_dir() {
            Kind::Folder
        } else if meta.is_symlink() {
            match std::fs::read_link(&full).at(&full)?.into_os_string() {
                to if to.to_str().is_some() => Kind::Link {
                    to: to.into_string().unwrap_or_default(),
                },
                _ => {
                    left_out.push(path.to_string());
                    return Ok(());
                }
            }
        } else if meta.is_file() {
            let runs = meta.permissions().mode() & 0o100 != 0;
            self.file(&full, runs)?
        } else {
            left_out.push(path.to_string());
            return Ok(());
        };
        let folder = kind == Kind::Folder;
        entries.push(Entry {
            path: path.to_string(),
            kind,
        });
        if !folder {
            return Ok(());
        }
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&full).at(&full)? {
            match entry.at(&full)?.file_name().into_string() {
                Ok(name) => names.push(name),
                Err(name) => left_out.push(format!("{path}/{}", name.to_string_lossy())),
            }
        }
        names.sort();
        for name in names {
            self.walk(root, &format!("{path}/{name}"), entries, left_out)?;
        }
        Ok(())
    }

    fn file(&mut self, full: &Path, runs: bool) -> Result<Kind, Error> {
        let mut file = std::fs::File::open(full).at(full)?;
        let (mut size, mut pieces) = (0, Vec::new());
        let mut plain = Vec::with_capacity(PIECE);
        loop {
            plain.clear();
            let mut piece = (&mut file).take(PIECE as u64);
            let read = piece.read_to_end(&mut plain).at(full)?;
            if read == 0 {
                return Ok(Kind::File { size, runs, pieces });
            }
            size += read as u64;
            pieces.push(self.piece(&plain)?);
        }
    }
}
