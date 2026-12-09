// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unpacking a downloaded archive so that nothing lands outside its folder.
//!
//! Every entry is checked before anything is written:
//!
//! - its path is relative and has no `..` component;
//! - no entry sits below a symbolic link of the same archive, so nothing is
//!   written through one;
//! - a symbolic link points inside the folder: relative, with `..` only as
//!   leading steps and never more of them than the link is deep;
//! - a hard link names a file (or a hard link to one) that came earlier in
//!   the same archive, never a directory or a symbolic link;
//! - only files, directories and links are unpacked (no devices or pipes).
//!
//! On macOS, names are compared ignoring case, as its file systems do.
//!
//! Then the unpacked tree is walked without following any link, and every
//! symbolic link in it is resolved from the folder it really sits in. One
//! that leads outside refuses the archive too, so a file system that folds
//! or rewrites names in a way the first pass does not foresee cannot carry a
//! link out of the folder.
//!
//! One bad entry refuses the whole archive, and whatever was unpacked is
//! removed again. Afterwards, anything read or moved out of the folder is
//! looked up with `resolve_inside`, which refuses a path that leads outside
//! it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use cap_std::fs::Dir;
use tar::EntryType;

/// Unpack a gzipped tar archive into `dest`, an empty folder, or say which
/// entry is refused.
pub(crate) fn unpack_tar_gz(payload: &[u8], dest: &Path) -> Result<(), String> {
    check_entries(payload)?;
    unpack_and_walk(payload, dest)
}

/// Unpack, then walk what was unpacked; on any failure, empty `dest` again.
fn unpack_and_walk(payload: &[u8], dest: &Path) -> Result<(), String> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(payload));
    let result = archive
        .unpack(dest)
        .map_err(|error| error.to_string())
        .and_then(|()| links_stay_inside(dest));
    if result.is_err() {
        empty(dest);
    }
    result
}

/// Remove everything inside `dir`, without following a link.
fn empty(dir: &Path) {
    if let Ok(dir) = Dir::open_ambient_dir(dir, cap_std::ambient_authority()) {
        empty_in(&dir, &|_| {});
    }
}

/// Remove everything inside the open folder `dir`, through folder handles
/// alone. Each folder is opened from the one it sits in, never through a
/// link: one swapped for a link after it was looked at is removed as the
/// link, and nothing it points to is opened, changed or removed. A folder
/// the archive made unreadable or unchangeable is first opened up to its
/// owner, by its name in its parent and without following a link, so it
/// can be emptied and removed too. `between` is called with each name
/// after its kind was looked at (tests swap a folder there).
fn empty_in(dir: &Dir, between: &dyn Fn(&str)) {
    let Ok(entries) = dir.entries() else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        between(&name.to_string_lossy());
        if is_dir {
            if let Some(sub) = open_up(dir, &name) {
                empty_in(&sub, between);
                let _ = dir.remove_dir(&name);
                continue;
            }
        }
        let _ = dir.remove_file(&name);
    }
}

/// The folder `name` in `dir`, opened up to its owner, never through a link.
fn open_up(dir: &Dir, name: &std::ffi::OsStr) -> Option<Dir> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(name.as_bytes()).ok()?;
    let at = dir.as_raw_fd();
    // SAFETY: `at` is an open folder and `name` one name, NUL-terminated.
    // The mode of a link is never changed: a link is left as it is.
    unsafe { libc::fchmodat(at, name.as_ptr(), 0o700, libc::AT_SYMLINK_NOFOLLOW) };
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: as above; the descriptor returned is owned here alone.
    let fd = unsafe { libc::openat(at, name.as_ptr(), flags) };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` was just opened and is not owned anywhere else.
    let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    // What was opened is a folder: its mode is set again through the handle.
    use std::os::unix::fs::PermissionsExt;
    let _ = file.set_permissions(std::fs::Permissions::from_mode(0o700));
    Some(Dir::from_std_file(file))
}

/// Every symbolic link below `dest` resolved from the folder it really sits
/// in, without following any link on the way: each must lead inside `dest`.
pub(crate) fn links_stay_inside(dest: &Path) -> Result<(), String> {
    let io = |error: std::io::Error| error.to_string();
    let root = dest.canonicalize().map_err(io)?;
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).map_err(io)? {
            let path = entry.map_err(io)?.path();
            let kind = std::fs::symlink_metadata(&path).map_err(io)?.file_type();
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_symlink() {
                let target = std::fs::read_link(&path).map_err(io)?;
                let parent = path.parent().unwrap_or(&dir).canonicalize().map_err(io)?;
                if !resolves_inside(&root, &parent, &target) {
                    let shown = path.strip_prefix(&root).unwrap_or(&path).display();
                    return Err(format!(
                        "refused entry \"{shown}\": it links to \"{}\", outside the archive's folder",
                        target.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Whether `target`, read from a link in the real folder `parent`, leads
/// inside `root`. Only leading `..` steps are taken, each from a real
/// folder; a `..` after a name could go anywhere a link there leads, so it
/// counts as out. The names after them stay inside: each link among them is
/// itself checked.
fn resolves_inside(root: &Path, parent: &Path, target: &Path) -> bool {
    let mut at = parent.to_path_buf();
    let mut forward = false;
    for component in target.components() {
        match component {
            Component::ParentDir if !forward => {
                if !at.pop() {
                    return false;
                }
            }
            Component::Normal(_) => forward = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    at.starts_with(root)
}

/// A name as the file system compares it: ignoring case on macOS.
fn folded(part: &str) -> String {
    if cfg!(target_os = "macos") {
        part.to_lowercase()
    } else {
        part.to_string()
    }
}

/// A path as plain components: `None` when it is absolute or climbs out.
fn plain(path: &Path) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(folded(&part.to_string_lossy())),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts)
}

/// Whether a symbolic link at `at` (plain components) pointing at `target`
/// stays inside the archive's folder.
fn link_stays_inside(at: &[String], target: &Path) -> bool {
    let mut climbs = 0;
    let mut forward = false;
    for component in target.components() {
        match component {
            Component::ParentDir if !forward => climbs += 1,
            Component::Normal(_) => forward = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    // The link's own directory is `at` without its last part.
    climbs < at.len()
}

fn check_entries(payload: &[u8]) -> Result<(), String> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(payload));
    let mut links = BTreeSet::new();
    let mut paths = Vec::new();
    // What each path holds so far: a file (or a hard link to one) or not.
    let mut is_file: BTreeMap<Vec<String>, bool> = BTreeMap::new();
    let entries = archive.entries().map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let kind = entry.header().entry_type();
        let path = entry.path().map_err(|error| error.to_string())?;
        let shown = path.display().to_string();
        let refused = |why: &str| Err(format!("refused entry \"{shown}\": {why}"));
        match kind {
            EntryType::XGlobalHeader | EntryType::XHeader => continue,
            EntryType::GNULongName | EntryType::GNULongLink => continue,
            EntryType::Regular | EntryType::Continuous | EntryType::Directory => {}
            EntryType::Symlink | EntryType::Link => {}
            _ => return refused("only files, directories and links are unpacked"),
        }
        let Some(parts) = plain(&path) else {
            return refused("its path leaves the archive's folder");
        };
        if parts.is_empty() {
            if kind == EntryType::Directory {
                continue;
            }
            return refused("it has no name");
        }
        if matches!(kind, EntryType::Symlink | EntryType::Link) {
            let target = entry
                .link_name()
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("refused entry \"{shown}\": a link with no target"))?;
            let inside = match kind {
                EntryType::Symlink => link_stays_inside(&parts, &target),
                _ => plain(&target).is_some_and(|target| !target.is_empty()),
            };
            if inside && kind == EntryType::Link {
                let named = plain(&target).unwrap_or_default();
                if named == parts || is_file.get(&named) != Some(&true) {
                    return refused(&format!(
                        "a hard link must name a file earlier in the archive, not \"{}\"",
                        target.display()
                    ));
                }
            }
            if !inside {
                return refused(&format!(
                    "it links to \"{}\", outside the archive's folder",
                    target.display()
                ));
            }
            if kind == EntryType::Symlink {
                links.insert(parts.clone());
            }
        }
        let file = matches!(
            kind,
            EntryType::Regular | EntryType::Continuous | EntryType::Link
        );
        is_file.insert(parts.clone(), file);
        paths.push((shown, parts));
    }
    // Nothing may be written through a link, whichever comes first.
    for (shown, parts) in &paths {
        if (1..parts.len()).any(|depth| links.contains(&parts[..depth])) {
            return Err(format!(
                "refused entry \"{shown}\": it sits below a link in the same archive"
            ));
        }
    }
    Ok(())
}

/// `path`, with every link in it followed, as long as it stays inside
/// `root`. A path that leads outside is refused, so nothing outside the
/// folder is read, copied or changed through a link.
pub(crate) fn resolve_inside(root: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let root = root.canonicalize()?;
    let resolved = path.canonicalize()?;
    if resolved.starts_with(&root) {
        return Ok(resolved);
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("{} leads outside {}", path.display(), root.display()),
    ))
}

/// Write `bytes` as a new file at `path`, never through a link: whatever
/// entry is there already is removed first, and the file is created only
/// if nothing takes its place in between.
pub(crate) fn write_new(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    use std::io::Write;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path)?,
        Ok(_) => std::fs::remove_file(path)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes.as_ref())
}

#[cfg(test)]
#[path = "unpack_tests.rs"]
mod tests;
