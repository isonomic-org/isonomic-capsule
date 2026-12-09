// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unpacking a downloaded archive. The first byte says whether the rest is
//! the gzipped archive itself, or a tar archive to gzip first (so the
//! fuzzer can change tar headers directly). The archive is unpacked into an
//! empty folder three folders deep inside a scratch folder that holds
//! nothing else but a file beside it. Whatever the archive holds:
//!
//! - nothing panics;
//! - nothing outside the destination is made, changed or linked to: the
//!   scratch folder holds exactly what it held, every folder and file
//!   outside the destination keeps its mode, and the file beside it keeps
//!   its content and its single name;
//! - an archive that is refused leaves the destination empty;
//! - an archive that is unpacked holds only files, folders and symbolic
//!   links, and every link leads inside the destination.

#![no_main]

use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use packaging::fuzzing::unpack_tar_gz;

const KEPT: &str = "kept as it is";

struct Scratch {
    _dir: tempfile::TempDir,
    top: PathBuf,
    dest: PathBuf,
    beside: PathBuf,
    /// The mode of each folder and file outside the destination.
    modes: Vec<(PathBuf, u32)>,
}

const OUTSIDE: &[&str] = &["", "a", "a/b", "a/b/c", "a/b/c/beside.txt"];

fn modes(top: &Path) -> Vec<(PathBuf, u32)> {
    OUTSIDE
        .iter()
        .map(|part| {
            let path = top.join(part);
            let mode = std::fs::symlink_metadata(&path).unwrap().mode();
            (path, mode)
        })
        .collect()
}

fn scratch() -> &'static Scratch {
    static SCRATCH: OnceLock<Scratch> = OnceLock::new();
    SCRATCH.get_or_init(|| {
        let shm = Path::new("/dev/shm");
        let dir = if shm.is_dir() {
            tempfile::tempdir_in(shm)
        } else {
            tempfile::tempdir()
        }
        .unwrap();
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let dest = top.join("a/b/c/dest");
        std::fs::create_dir_all(&dest).unwrap();
        let beside = top.join("a/b/c/beside.txt");
        std::fs::write(&beside, KEPT).unwrap();
        let modes = modes(&top);
        Scratch {
            _dir: dir,
            top,
            dest,
            beside,
            modes,
        }
    })
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// `path` with `.` and `..` taken as written, no link followed.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Whether the link at `link` leads inside `root`, following each link on
/// the way, at most 40 of them.
fn leads_inside(root: &Path, link: &Path) -> bool {
    let mut at = link.to_path_buf();
    for _ in 0..40 {
        let target = std::fs::read_link(&at).unwrap();
        let next = lexical(&at.parent().unwrap().join(target));
        if !next.starts_with(root) {
            return false;
        }
        if let Ok(there) = std::fs::canonicalize(&next) {
            return there.starts_with(root);
        }
        // A dangling target, or a loop: where the steps before the last
        // lead, with links followed.
        let Some(Ok(parent)) = next.parent().map(std::fs::canonicalize) else {
            return true;
        };
        if !parent.starts_with(root) {
            return false;
        }
        let next = parent.join(next.file_name().unwrap_or_default());
        match std::fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => at = next,
            _ => return true,
        }
    }
    // A loop: nothing is reached through it.
    true
}

fn check_tree(root: &Path, dir: &Path) {
    // The archive may have made a folder unreadable; the check reads it.
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        let kind = meta.file_type();
        if kind.is_dir() {
            check_tree(root, &path);
        } else if kind.is_symlink() {
            assert!(leads_inside(root, &path), "{} leads out", path.display());
        } else {
            assert!(kind.is_file(), "{} is not a file", path.display());
        }
    }
}

/// Make everything below `dir` writable again, then remove it.
fn clear(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
            clear(&path);
            std::fs::remove_dir(&path).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let payload = if mode & 1 == 1 {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(rest).unwrap();
        gz.finish().unwrap()
    } else {
        rest.to_vec()
    };
    let s = scratch();
    let result = unpack_tar_gz(&payload, &s.dest);
    // Nothing outside the destination changed.
    assert_eq!(names(&s.top), ["a"]);
    assert_eq!(names(&s.top.join("a")), ["b"]);
    assert_eq!(names(&s.top.join("a/b")), ["c"]);
    assert_eq!(names(&s.top.join("a/b/c")), ["beside.txt", "dest"]);
    let meta = std::fs::symlink_metadata(&s.beside).unwrap();
    assert!(
        meta.is_file() && meta.nlink() == 1,
        "the file beside was linked to"
    );
    assert_eq!(std::fs::read_to_string(&s.beside).unwrap(), KEPT);
    assert_eq!(
        modes(&s.top),
        s.modes,
        "a mode outside the destination changed"
    );
    let dest = std::fs::symlink_metadata(&s.dest).unwrap();
    assert!(dest.is_dir(), "the destination was replaced");
    match result {
        Ok(()) => check_tree(&s.dest, &s.dest),
        Err(why) => assert!(
            names(&s.dest).is_empty(),
            "refused ({why}) but left {:?}",
            names(&s.dest)
        ),
    }
    let _ = std::fs::set_permissions(&s.dest, std::fs::Permissions::from_mode(0o700));
    clear(&s.dest);
});
