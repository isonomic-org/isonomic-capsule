// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The one way a folder is opened: resolved, judged against the places
//! that can never be linked, opened without following a final link, and
//! kept only if the handle is the very folder that was judged (a
//! capability handle).
//!
//! It is used when a folder is linked and every time a linked folder is
//! opened again: after a restart, for the file service, and to say whether
//! the folder is reachable. A stored path is never trusted on its own. A
//! folder that was moved away, or swapped for a link, no longer resolves
//! to the path that was linked: it is not reachable and yields no handle,
//! wherever the link points.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cap_std::fs::Dir;

use super::places::Places;
use super::store::Folder;
use super::Open;

/// Why a folder was not opened.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refused {
    /// It is not there, is not a folder, or is no longer the folder that
    /// was linked.
    Unopenable,
    /// It can never be linked.
    Place(&'static str),
}

/// What a path that does not start at the root is answered.
pub const RELATIVE: &str = "Only a folder's full path can be linked.";

/// Resolve `path` and judge where it really is. `linked` is the resolved
/// path a folder was linked under: the folder must still resolve to it.
pub(super) fn judged(
    places: &Places,
    path: &Path,
    linked: Option<&str>,
) -> Result<PathBuf, Refused> {
    if !path.is_absolute() {
        return Err(Refused::Place(RELATIVE));
    }
    let real = std::fs::canonicalize(path).map_err(|_| Refused::Unopenable)?;
    if linked.is_some_and(|linked| real != Path::new(linked)) {
        return Err(Refused::Unopenable);
    }
    match places.refused(&real) {
        Some(why) => Err(Refused::Place(why)),
        None => Ok(real),
    }
}

/// Open the judged folder `real`. The open follows no final link, and the
/// handle is kept only if it is the folder `real` itself names now (its own
/// device and file numbers, read without following a link) and `real`
/// still resolves to itself, so no step of it became a link since it was
/// judged.
pub(super) fn open_judged(real: &Path) -> Option<Arc<Dir>> {
    use cap_std::fs::MetadataExt as _;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(real)
        .ok()?;
    let dir = Dir::from_std_file(file);
    let held = dir.dir_metadata().ok()?;
    let named = std::fs::symlink_metadata(real).ok()?;
    let same = named.is_dir() && held.dev() == named.dev() && held.ino() == named.ino();
    let unmoved = std::fs::canonicalize(real).is_ok_and(|again| again == real);
    (same && unmoved).then(|| Arc::new(dir))
}

/// Resolve, judge, open and confirm, in that order.
pub(super) fn opened(
    places: &Places,
    path: &Path,
    linked: Option<&str>,
) -> Result<(PathBuf, Arc<Dir>), Refused> {
    let real = judged(places, path, linked)?;
    let dir = open_judged(&real).ok_or(Refused::Unopenable)?;
    Ok((real, dir))
}

fn same_folder(a: &Dir, b: &Dir) -> bool {
    use cap_std::fs::MetadataExt as _;
    match (a.dir_metadata(), b.dir_metadata()) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

impl Open {
    /// The linked folder's handle, if the folder passes now: judged and
    /// opened afresh each time. The handle already held is kept when it is
    /// the same folder; one that no longer passes is let go.
    pub(super) fn handle(&mut self, places: &Places, folder: &Folder) -> Option<Arc<Dir>> {
        let path = Path::new(&folder.path);
        let Ok((_, fresh)) = opened(places, path, Some(&folder.path)) else {
            self.handles.remove(&folder.n);
            return None;
        };
        let held = self.handles.get(&folder.n);
        if let Some(held) = held.filter(|held| same_folder(held, &fresh)) {
            return Some(Arc::clone(held));
        }
        self.handles.insert(folder.n, Arc::clone(&fresh));
        Some(fresh)
    }
}

/// A folder linked for an app, as the file service sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    /// The folder's id, the scope id of its grants.
    pub id: String,
    /// What the person and the model call it.
    pub name: String,
    /// Where it was linked, resolved: the path a link inside it may name.
    pub path: PathBuf,
    /// Linked for reading and writing.
    pub writable: bool,
}

impl super::Permissions {
    /// The folders linked for `app`, in the order they were linked. A
    /// folder listed here is not yet reachable or allowed: the service
    /// opens it with [`super::Permissions::folder`] and checks its grant
    /// with [`super::Permissions::act`] at every call.
    pub fn linked(&self, app: &str) -> Vec<Linked> {
        use isonomic_proto::permissions::FolderAccess;
        let listed = self.with(|open| {
            let mut mine: Vec<&Folder> = open.folders.iter().filter(|f| f.app == app).collect();
            mine.sort_by_key(|f| f.n);
            let linked = |f: &&Folder| Linked {
                id: f.id(),
                name: f.name.clone(),
                path: PathBuf::from(&f.path),
                writable: f.access == FolderAccess::ReadWrite,
            };
            mine.iter().map(linked).collect()
        });
        listed.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A home folder with `Design`, `Other` and a key folder in it.
    fn home() -> (tempfile::TempDir, PathBuf, Places) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let home = root.join("home");
        for name in ["Design/inner", "Other/inner", ".ssh/inner"] {
            std::fs::create_dir_all(home.join(name)).unwrap();
        }
        let places = Places::new(&root.join("capsule"), Some(&home));
        (dir, home, places)
    }

    #[test]
    fn a_folder_is_opened_where_it_was_judged() {
        let (_dir, home, places) = home();
        let (real, _handle) = opened(&places, &home.join("Design"), None).unwrap();
        assert_eq!(real, home.join("Design"));
        let linked = real.to_str();
        assert!(opened(&places, &real, linked).is_ok());
        // A link is judged as the place it points at.
        symlink(home.join(".ssh"), home.join("Keys")).unwrap();
        let refused = opened(&places, &home.join("Keys"), None).unwrap_err();
        assert!(matches!(refused, Refused::Place(_)));
        assert_eq!(
            opened(&places, &home.join("Missing"), None).unwrap_err(),
            Refused::Unopenable
        );
    }

    #[test]
    fn a_path_that_is_not_full_is_refused_before_it_is_resolved() {
        let (_dir, _home, places) = home();
        for path in ["Design", "./Design", "../home/Design", "", "~/Design"] {
            let refused = opened(&places, Path::new(path), None).unwrap_err();
            assert_eq!(refused, Refused::Place(RELATIVE), "{path}");
        }
    }

    /// A linked folder swapped for a link is no longer the folder that was
    /// linked, whether the link points at a key folder or anywhere else.
    #[test]
    fn a_linked_folder_swapped_for_a_link_is_not_opened() {
        let (_dir, home, places) = home();
        let design = home.join("Design");
        let linked = design.to_str().unwrap().to_string();
        for target in [".ssh", "Other"] {
            std::fs::rename(&design, home.join("Design-away")).unwrap();
            symlink(home.join(target), &design).unwrap();
            let refused = opened(&places, &design, Some(&linked)).unwrap_err();
            assert_eq!(refused, Refused::Unopenable, "{target}");
            std::fs::remove_file(&design).unwrap();
            std::fs::rename(home.join("Design-away"), &design).unwrap();
            assert!(opened(&places, &design, Some(&linked)).is_ok());
        }
    }

    /// The swap between judging and opening: the folder itself becomes a
    /// link after it was judged. The open follows no final link.
    #[test]
    fn a_folder_swapped_for_a_link_after_it_was_judged_is_not_opened() {
        let (_dir, home, places) = home();
        let real = judged(&places, &home.join("Design"), None).unwrap();
        std::fs::rename(&real, home.join("Design-away")).unwrap();
        for target in [".ssh", "Other"] {
            symlink(home.join(target), &real).unwrap();
            assert!(open_judged(&real).is_none(), "{target}");
            std::fs::remove_file(&real).unwrap();
        }
    }

    /// The same swap one step up: a folder on the way becomes a link, so
    /// the judged path now names a folder somewhere else. The handle is
    /// not kept, because the path no longer resolves to itself.
    #[test]
    fn a_step_swapped_for_a_link_after_the_folder_was_judged_is_not_opened() {
        let (_dir, home, places) = home();
        let real = judged(&places, &home.join("Design/inner"), None).unwrap();
        std::fs::rename(home.join("Design"), home.join("Design-away")).unwrap();
        for target in [".ssh", "Other"] {
            symlink(home.join(target), home.join("Design")).unwrap();
            assert!(real.is_dir(), "the swapped path names a folder");
            assert!(open_judged(&real).is_none(), "{target}");
            std::fs::remove_file(home.join("Design")).unwrap();
        }
    }
}
