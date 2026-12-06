// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replacing a whole file so that a crash or a power cut leaves the old
//! contents or the new, never part of either and never an empty file.
//!
//! The bytes go to a part file beside the target, under a name no other
//! write uses. The part file is synced, renamed over the target, and the
//! folder is synced so the rename itself is on disk.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A part file's name: the target's, this process and a count, so two
/// writes at once never share one.
fn part_of(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(format!(
        ".{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

/// Replace `path` with `bytes`, durably. The folder is made if missing. On
/// an error the target is as it was and no part file is left.
pub fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let part = part_of(path);
    let written = (|| {
        let mut file = File::create(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&part, path)?;
        // The rename is a change to the folder: without this it can be
        // undone by a power cut even though the file's bytes are safe.
        File::open(folder)?.sync_all()
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_is_made_then_replaced_whole_with_nothing_left_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep").join("list.json");
        write(&path, b"first, and longer").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first, and longer");
        write(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert_eq!(names(path.parent().unwrap()), ["list.json"]);
    }

    #[test]
    fn a_write_that_fails_leaves_the_target_and_no_part_file() {
        let dir = tempfile::tempdir().unwrap();
        // A folder with something in it cannot be renamed over.
        let path = dir.path().join("list.json");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("kept"), b"kept").unwrap();
        assert!(write(&path, b"new").is_err());
        assert_eq!(names(dir.path()), ["list.json"]);
        assert_eq!(std::fs::read(path.join("kept")).unwrap(), b"kept");
    }

    #[test]
    fn writes_at_once_never_share_a_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        let contents: Vec<Vec<u8>> = (0..8u8).map(|i| vec![b'a' + i; 64 * 1024]).collect();
        let threads: Vec<_> = contents
            .iter()
            .cloned()
            .map(|bytes| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        write(&path, &bytes).unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let last = std::fs::read(&path).unwrap();
        assert!(contents.contains(&last), "one write's bytes, whole");
        assert_eq!(names(dir.path()), ["list.json"]);
    }
}
