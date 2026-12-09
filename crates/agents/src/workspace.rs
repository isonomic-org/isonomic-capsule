// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sessions' command workspaces on disk: made on a session's first
//! command, measured while a command runs, removed with the session.
//! Everything here touches the file system, so callers on the runtime run
//! it on a blocking thread.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use harness_core::SessionId;

/// What a workspace holds: bytes on disk and entries (files, folders,
/// links), so neither many small files nor one large one fills the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub bytes: u64,
    pub entries: u64,
}

impl Usage {
    /// No bound: count everything.
    pub const UNBOUNDED: Usage = Usage {
        bytes: u64::MAX,
        entries: u64::MAX,
    };

    /// Whether this is past `limit` in either measure.
    pub fn exceeds(&self, limit: &Usage) -> bool {
        self.bytes > limit.bytes || self.entries > limit.entries
    }

    /// The larger of the two in each measure.
    pub fn max(self, other: Usage) -> Usage {
        Usage {
            bytes: self.bytes.max(other.bytes),
            entries: self.entries.max(other.entries),
        }
    }
}

/// A session id names its workspace's folder, so one that could name
/// another path is refused.
pub fn check_id(session: &SessionId) -> Result<&str, String> {
    let id = session.as_str();
    let safe = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    match safe {
        true => Ok(id),
        false => Err(format!("session id {id:?} cannot name a workspace")),
    }
}

/// The session's workspace under `root`, with its `tmp`, made if missing.
/// An earlier command may have closed either; the owner's rights to them
/// are given back first, so the next command finds them open.
pub fn make(root: &Path, session: &SessionId) -> Result<PathBuf, String> {
    let dir = root.join(check_id(session)?);
    for path in [dir.clone(), dir.join("tmp")] {
        match folder(&path) {
            Err(e) if !gone(&e) => return Err(format!("{}: {e}", path.display())),
            _ => {}
        }
    }
    std::fs::create_dir_all(dir.join("tmp")).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// What `dir` holds, the folder itself not counted. Links are counted,
/// never followed. The walk stops as soon as the count passes `stop_past`,
/// so a check against a cap costs no more than the cap.
///
/// A command may take away its own rights to its folders (the sandbox
/// does not govern a folder's mode), so the walk gives the owner's rights
/// back to each folder it finds closed, through a handle on that folder
/// itself, never through a link ([`folder`]). An entry that went away
/// since it was listed is passed over; any other failure is an error, and
/// callers count a workspace they cannot measure as full.
pub fn usage(dir: &Path, stop_past: &Usage) -> io::Result<Usage> {
    let mut used = Usage {
        bytes: 0,
        entries: 0,
    };
    // Folders still to walk, each by its parent's handle and its name, so
    // only the handles of folders with pending children stay open.
    let mut pending: Vec<(Rc<Folder>, OsString)> = Vec::new();
    let mut next = Some(Rc::new(folder(dir)?));
    loop {
        let here = match next.take() {
            Some(here) => here,
            None => match pending.pop() {
                None => return Ok(used),
                Some((parent, name)) => match folder(&parent.path().join(name)) {
                    Ok(here) => Rc::new(here),
                    Err(e) if gone(&e) => continue,
                    Err(e) => return Err(e),
                },
            },
        };
        for entry in std::fs::read_dir(here.path())? {
            let entry = match entry {
                Err(e) if gone(&e) => continue,
                entry => entry?,
            };
            let meta = match entry.path().symlink_metadata() {
                Err(e) if gone(&e) => continue,
                meta => meta?,
            };
            used.entries += 1;
            used.bytes = used.bytes.saturating_add(on_disk(&meta));
            if used.exceeds(stop_past) {
                return Ok(used);
            }
            if meta.is_dir() {
                pending.push((Rc::clone(&here), entry.file_name()));
            }
        }
    }
}

/// Whether `e` says an entry went away since it was listed: removed, or
/// replaced by something that is not a folder.
fn gone(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(ENOTDIR)
}

#[cfg(unix)]
const ENOTDIR: i32 = libc::ENOTDIR;
#[cfg(not(unix))]
const ENOTDIR: i32 = -1;

/// A real folder (never a link) to walk, held open by a handle that asks
/// no right on it, so a later change to the path cannot redirect the walk.
#[cfg(target_os = "linux")]
struct Folder(std::fs::File);

#[cfg(target_os = "linux")]
impl Folder {
    /// A path that always leads to the held folder.
    fn path(&self) -> PathBuf {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }
}

/// Open `path` as a [`Folder`] and give its owner full rights to it if
/// any were taken away. A link, or anything else that is not a folder,
/// is refused; the mode is changed on the folder the handle holds.
#[cfg(target_os = "linux")]
fn folder(path: &Path) -> io::Result<Folder> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)?;
    let here = Folder(handle);
    let mode = here.0.metadata()?.mode() & 0o7777;
    if mode & 0o700 != 0o700 {
        let open = std::fs::Permissions::from_mode(mode | 0o700);
        std::fs::set_permissions(here.path(), open)?;
    }
    Ok(here)
}

/// Elsewhere the engine runs no command, so no folder is opened back up.
#[cfg(not(target_os = "linux"))]
struct Folder(PathBuf);

#[cfg(not(target_os = "linux"))]
impl Folder {
    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

#[cfg(not(target_os = "linux"))]
fn folder(path: &Path) -> io::Result<Folder> {
    match path.symlink_metadata()?.is_dir() {
        true => Ok(Folder(path.to_path_buf())),
        false => Err(io::Error::from(io::ErrorKind::NotADirectory)),
    }
}

/// The bytes a file takes on disk: a sparse file counts what it holds,
/// not the size it claims.
#[cfg(unix)]
fn on_disk(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::blocks(meta).saturating_mul(512)
}

#[cfg(not(unix))]
fn on_disk(meta: &std::fs::Metadata) -> u64 {
    meta.len()
}

/// Remove the workspaces of `sessions` under `root`. A session that never
/// ran a command has none. Returns what could not be removed.
pub fn remove(root: &Path, sessions: &[SessionId]) -> Vec<String> {
    sessions
        .iter()
        .filter_map(|session| {
            let id = check_id(session).ok()?;
            remove_dir(&root.join(id)).err()
        })
        .collect()
}

/// Remove every workspace under `root` whose session is not in `live`:
/// those of sessions purged while the engine was not there to remove them.
/// Returns what could not be removed.
pub fn prune(root: &Path, live: &HashSet<String>) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        // No workspaces yet.
        return Vec::new();
    };
    let mut failed = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !live.contains(&name) {
            if let Err(e) = remove_dir(&entry.path()) {
                failed.push(e);
            }
        }
    }
    failed
}

/// Remove `dir` and all it holds. A command may have taken away its own
/// rights to some of its folders; those are given back first, never
/// following a link, and the removal tried again.
fn remove_dir(dir: &Path) -> Result<(), String> {
    let fail = |e: io::Error| format!("{}: {e}", dir.display());
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => {
            open_up(dir);
            match std::fs::remove_dir_all(dir) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(fail(e)),
                _ => Ok(()),
            }
        }
    }
}

/// Give the engine full rights to every real folder beneath `dir`.
#[cfg(unix)]
fn open_up(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let is_dir = folder.symlink_metadata().is_ok_and(|m| m.is_dir());
        if !is_dir {
            continue;
        }
        let _ = std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700));
        if let Ok(entries) = std::fs::read_dir(&folder) {
            folders.extend(entries.flatten().map(|e| e.path()));
        }
    }
}

#[cfg(not(unix))]
fn open_up(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_counts_entries_and_stops_past_the_bound() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..5 {
            std::fs::write(dir.path().join(format!("f{i}")), [0u8; 8192]).unwrap();
        }
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let all = usage(dir.path(), &Usage::UNBOUNDED).unwrap();
        assert_eq!(all.entries, 6);
        assert!(all.bytes >= 5 * 8192, "{all:?}");
        let bound = Usage {
            bytes: u64::MAX,
            entries: 2,
        };
        let cut = usage(dir.path(), &bound).unwrap();
        assert_eq!(cut.entries, 3);
        assert!(cut.exceeds(&bound));
    }

    /// A command may close its folders, or its whole workspace, to its
    /// owner; the measure opens them back up and counts what they hold.
    #[cfg(target_os = "linux")]
    #[test]
    fn closed_folders_are_opened_and_measured() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = make(root.path(), &SessionId::new("ses_shut")).unwrap();
        let shut = dir.join("shut");
        std::fs::create_dir_all(shut.join("deeper")).unwrap();
        std::fs::write(shut.join("deeper/file"), [1u8; 8192]).unwrap();
        let mode = |p: &Path| p.symlink_metadata().unwrap().permissions().mode() & 0o777;
        let close = |p: &Path| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o000)).unwrap();
        };
        close(&shut.join("deeper"));
        close(&shut);
        close(&dir);
        let used = usage(&dir, &Usage::UNBOUNDED).unwrap();
        // tmp, shut, deeper and the file.
        assert_eq!(used.entries, 4, "{used:?}");
        assert!(used.bytes >= 8192, "{used:?}");
        for p in [&dir, &shut, &shut.join("deeper")] {
            assert_eq!(mode(p), 0o700, "{}", p.display());
        }
        // The next command's workspace is open again too.
        close(&dir.join("tmp"));
        close(&dir);
        assert_eq!(make(root.path(), &SessionId::new("ses_shut")).unwrap(), dir);
        assert_eq!(mode(&dir.join("tmp")), 0o700);
    }

    /// A link is counted, never followed or opened up, wherever it points.
    #[cfg(target_os = "linux")]
    #[test]
    fn links_are_never_opened_up() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let kept = std::fs::Permissions::from_mode(0o500);
        std::fs::set_permissions(outside.path(), kept).unwrap();
        let dir = make(root.path(), &SessionId::new("ses_link")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.join("away")).unwrap();
        let used = usage(&dir, &Usage::UNBOUNDED).unwrap();
        assert_eq!(used.entries, 2, "{used:?}");
        assert!(folder(&dir.join("away")).is_err());
        let mode = outside.path().metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o500);
        let back = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(outside.path(), back).unwrap();
    }

    /// A workspace that cannot be measured is an error, not an empty one.
    #[test]
    fn a_workspace_that_cannot_be_measured_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        assert!(usage(&root.path().join("missing"), &Usage::UNBOUNDED).is_err());
        let file = root.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(usage(&file, &Usage::UNBOUNDED).is_err());
    }

    #[test]
    fn removal_takes_only_the_named_or_dead_sessions() {
        let root = tempfile::tempdir().unwrap();
        let ids = ["ses_a", "ses_b", "ses_c"].map(SessionId::new);
        for id in &ids {
            make(root.path(), id).unwrap();
        }
        assert!(remove(root.path(), &ids[..1]).is_empty());
        assert!(!root.path().join("ses_a").exists());
        // A session without a workspace, or with an id that names no
        // folder, is passed over.
        let odd = [SessionId::new("ses_never"), SessionId::new("../ses_b")];
        assert!(remove(root.path(), &odd).is_empty());
        assert!(root.path().join("ses_b").exists());
        let live = HashSet::from(["ses_c".to_string()]);
        assert!(prune(root.path(), &live).is_empty());
        assert!(!root.path().join("ses_b").exists());
        assert!(root.path().join("ses_c/tmp").is_dir());
        assert!(prune(&root.path().join("missing"), &live).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_the_command_closed_is_removed_too() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = make(root.path(), &SessionId::new("ses_shut")).unwrap();
        let shut = dir.join("shut");
        std::fs::create_dir(&shut).unwrap();
        std::fs::write(shut.join("file"), b"x").unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(remove(root.path(), &[SessionId::new("ses_shut")]).is_empty());
        assert!(!dir.exists());
    }
}
