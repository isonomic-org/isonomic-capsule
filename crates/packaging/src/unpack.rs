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
//! - a hard link names another entry by a plain relative path;
//! - only files, directories and links are unpacked (no devices or pipes).
//!
//! One bad entry refuses the whole archive. Afterwards, anything read or
//! moved out of the folder is looked up with `resolve_inside`, which refuses
//! a path that leads outside it.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use tar::EntryType;

/// Unpack a gzipped tar archive into `dest`, or say which entry is refused.
pub(crate) fn unpack_tar_gz(payload: &[u8], dest: &Path) -> Result<(), String> {
    check_entries(payload)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(payload));
    archive.unpack(dest).map_err(|error| error.to_string())
}

/// A path as plain components: `None` when it is absolute or climbs out.
fn plain(path: &Path) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().to_string()),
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

#[cfg(test)]
#[path = "unpack_tests.rs"]
mod tests;
