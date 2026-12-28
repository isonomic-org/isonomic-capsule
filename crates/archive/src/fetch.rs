// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bringing a snapshot to a computer, beside what it has.

use std::collections::{HashMap, HashSet};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use capsule_core::{durable, private, CapsulePaths, CAPSULE_FORMAT, DATABASE_MAJOR};

use crate::destination::{Destination, Head};
use crate::error::At;
use crate::index::{Entry, Index, Kind};
use crate::pack::Opened;
use crate::{contents, registry_file, ArchiveKey, Error, PackId, Unwatched, Watch};

/// `restore/` in the Capsule: what was fetched and how far it is.
pub(crate) struct Staging(pub PathBuf);

impl Staging {
    pub fn of(root: &Path) -> Self {
        Self(root.join("restore"))
    }
    /// The snapshot's files, by the paths they will have.
    pub fn files(&self) -> PathBuf {
        self.0.join("files")
    }
    /// Which snapshot this is.
    pub fn from(&self) -> PathBuf {
        self.0.join("from")
    }
    /// The packs whose pieces are all written.
    fn done(&self) -> PathBuf {
        self.0.join("done")
    }
    /// Everything is here and on disk.
    pub fn ready(&self) -> PathBuf {
        self.0.join("ready")
    }
    /// The registry is this computer's, and parts may have moved. Holds the
    /// name of the folder for what was there before.
    pub fn adapted(&self) -> PathBuf {
        self.0.join("adapted")
    }
}

/// What a fetch came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fetched {
    pub files: usize,
    /// When the snapshot was made, in Unix seconds, by the clock of the
    /// computer that made it.
    pub made_at: u64,
    /// Packs read this time, without the list.
    pub packs: usize,
}

/// Fetches the snapshot `head` names into `restore/`. The engine may be
/// running. Nothing of the Capsule changes until [`crate::apply`].
///
/// The caller has shown the person how old the snapshot is
/// ([`crate::Found::freshness`]) and they chose it. A fetch that is cut short
/// goes on where it stopped; another snapshot starts afresh.
pub fn fetch(
    paths: &CapsulePaths,
    key: &ArchiveKey,
    from: &dyn Destination,
    head: &Head,
) -> Result<Fetched, Error> {
    fetch_watched(paths, key, from, head, &Unwatched)
}

/// Whether a restore may go over this Capsule: [`Error::NotFresh`] once it
/// holds chats, memory, automations or files.
pub fn fresh(paths: &CapsulePaths) -> Result<(), Error> {
    let registry = paths.registry_db();
    if registry.exists() && registry_file::used(&registry)? {
        return Err(Error::NotFresh);
    }
    Ok(())
}

/// [`fetch`], telling `watch` the bytes read as each pack comes, and
/// stopping before the next pack once `watch.stopped`: then
/// [`Error::Stopped`], and a later fetch of the same snapshot goes on
/// where this one ended.
pub fn fetch_watched(
    paths: &CapsulePaths,
    key: &ArchiveKey,
    from: &dyn Destination,
    head: &Head,
    watch: &dyn Watch,
) -> Result<Fetched, Error> {
    let staging = Staging::of(paths.root());
    if staging.adapted().exists() {
        return Err(Error::Unfinished);
    }
    fresh(paths)?;
    if head.epoch != key.epoch() {
        return Err(Error::WrongKey);
    }
    let index = Index::open(key, head.root, from.get_pack(head.root)?)?;
    if index.capsule_format > CAPSULE_FORMAT
        || index.registry_schema > registry::store::schema::SCHEMA_VERSION
    {
        return Err(Error::Newer);
    }
    let registry = |e: &Entry| e.path == contents::REGISTRY && matches!(e.kind, Kind::File { .. });
    if !index.entries.iter().any(registry) {
        return Err(Error::BadBackup("it has no list of apps and chats"));
    }

    let same = std::fs::read_to_string(staging.from()).is_ok_and(|t| t == head.root.to_string());
    if !same {
        // Only ever holds what a fetch wrote.
        remove(&staging.0)?;
        private::user_only_dir(&staging.0).at(&staging.0)?;
        durable::write(&staging.from(), head.root.to_string().as_bytes()).at(&staging.0)?;
    }
    let files = index.entries.iter();
    let mut fetched = Fetched {
        files: files
            .filter(|e| matches!(e.kind, Kind::File { .. }))
            .count(),
        made_at: index.made_at,
        packs: 0,
    };
    if staging.ready().exists() {
        return Ok(fetched);
    }
    let base = staging.files();
    lay_out(&base, &index)?;
    fetched.packs = fill(&staging, &index, key, from, watch)?;
    finish(&base, &index)?;
    check_database(&base)?;
    durable::write(&staging.ready(), b"").at(&staging.0)?;
    Ok(fetched)
}

/// Throws away a fetched restore that is not being put in place. Returns
/// whether there was one. One that [`crate::apply`] began is left: it must
/// be finished.
pub fn discard(paths: &CapsulePaths) -> Result<bool, Error> {
    let staging = Staging::of(paths.root());
    if staging.adapted().exists() {
        return Err(Error::Unfinished);
    }
    let there = staging.0.exists();
    remove(&staging.0)?;
    Ok(there)
}

/// Whether a fetched restore waits to be put in place.
pub fn waiting(paths: &CapsulePaths) -> bool {
    Staging::of(paths.root()).ready().exists()
}

pub(crate) fn remove(folder: &Path) -> Result<(), Error> {
    match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).at(folder),
        _ => Ok(()),
    }
}

/// Makes the folders and the files at their sizes.
fn lay_out(base: &Path, index: &Index) -> Result<(), Error> {
    private::create_dir_all(base).at(base)?;
    for entry in &index.entries {
        let path = base.join(&entry.path);
        match &entry.kind {
            Kind::Folder => private::create_dir_all(&path).at(&path)?,
            Kind::File { size, .. } => {
                if let Some(folder) = path.parent() {
                    private::create_dir_all(folder).at(folder)?;
                }
                let mut options = private::file_options();
                let file = options.write(true).create(true).truncate(false).open(&path);
                let file = file.at(&path)?;
                file.set_len(*size).at(&path)?;
            }
            Kind::Link { .. } => {}
        }
    }
    Ok(())
}

/// Reads each pack once and writes its pieces where they go. Returns how
/// many were read.
fn fill(
    staging: &Staging,
    index: &Index,
    key: &ArchiveKey,
    from: &dyn Destination,
    watch: &dyn Watch,
) -> Result<usize, Error> {
    let base = staging.files();
    let lengths = index.lengths();
    // Each piece's places: which file, and where in it.
    let mut places: HashMap<u32, Vec<(&str, u64)>> = HashMap::new();
    for entry in &index.entries {
        if let Kind::File { pieces, .. } = &entry.kind {
            let mut at = 0;
            for n in pieces {
                places.entry(*n).or_default().push((&entry.path, at));
                at += lengths[*n as usize];
            }
        }
    }
    let done = std::fs::read_to_string(staging.done()).unwrap_or_default();
    let done: HashSet<&str> = done.lines().collect();
    let is_done = |id: PackId| done.contains(id.to_string().as_str());
    let total: u64 = index.packs.iter().map(|p| p.size).sum();
    let mut moved: u64 = index
        .packs
        .iter()
        .filter(|p| is_done(p.id))
        .map(|p| p.size)
        .sum();
    watch.moved(moved, Some(total));
    let (mut first, mut read) = (0u32, 0);
    for pack in &index.packs {
        let start = first;
        first += pack.pieces.len() as u32;
        if is_done(pack.id) {
            continue;
        }
        if watch.stopped() {
            return Err(Error::Stopped);
        }
        let open = Opened::new(key, pack.id, from.get_pack(pack.id)?)?;
        read += 1;
        // By file, so that each is opened and synced once.
        let mut writes: HashMap<&str, Vec<(u64, usize)>> = HashMap::new();
        for n in 0..pack.pieces.len() {
            for (path, at) in places.get(&(start + n as u32)).into_iter().flatten() {
                writes.entry(path).or_default().push((*at, n));
            }
        }
        for (path, pieces) in writes {
            let path = base.join(path);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .at(&path)?;
            for (at, n) in pieces {
                let piece = pack.pieces[n];
                let plain = open.piece(n, piece.start, piece.len)?;
                file.seek(SeekFrom::Start(at)).at(&path)?;
                file.write_all(&plain).at(&path)?;
            }
            file.sync_all().at(&path)?;
        }
        note(&staging.done(), pack.id)?;
        moved += pack.size;
        watch.moved(moved, Some(total));
    }
    Ok(read)
}

/// A line cut short by a crash names no pack, so that pack is read again.
fn note(done: &Path, id: PackId) -> Result<(), Error> {
    let mut file = private::append(done).at(done)?;
    writeln!(file, "{id}").at(done)?;
    file.sync_all().at(done)
}

/// Links, last so that nothing is ever written through one, then modes,
/// then every folder's own entries on disk.
fn finish(base: &Path, index: &Index) -> Result<(), Error> {
    for entry in &index.entries {
        let path = base.join(&entry.path);
        match &entry.kind {
            Kind::Link { to } => {
                if let Some(folder) = path.parent() {
                    private::create_dir_all(folder).at(folder)?;
                }
                match std::os::unix::fs::symlink(to, &path) {
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        // From an earlier try, or something else's place.
                        let there = std::fs::read_link(&path).at(&path)?;
                        if there != Path::new(to) {
                            return Err(Error::BadBackup("a link is in another file's place"));
                        }
                    }
                    made => made.at(&path)?,
                }
            }
            Kind::File { runs, .. } => {
                let mode = if *runs { 0o700 } else { 0o600 };
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(&path, mode).at(&path)?;
                std::fs::File::open(&path)
                    .and_then(|file| file.sync_all())
                    .at(&path)?;
            }
            Kind::Folder => {}
        }
    }
    sync_folders(base)
}

fn sync_folders(folder: &Path) -> Result<(), Error> {
    for entry in std::fs::read_dir(folder).at(folder)? {
        let entry = entry.at(folder)?;
        if entry.file_type().at(folder)?.is_dir() {
            sync_folders(&entry.path())?;
        }
    }
    durable::sync_folder(folder).at(folder)
}

/// A database of another major version cannot be opened here.
fn check_database(base: &Path) -> Result<(), Error> {
    let version = base.join(contents::DATABASE).join("PG_VERSION");
    let Ok(text) = std::fs::read_to_string(&version) else {
        return Ok(());
    };
    match text.trim().parse() {
        Ok(DATABASE_MAJOR) => Ok(()),
        Ok(found) => Err(capsule_core::FormatError::Database { found }.into()),
        Err(_) => Err(Error::BadBackup("the database has no version")),
    }
}
