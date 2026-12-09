// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replacing a whole file so that a crash or a power cut leaves the old
//! contents or the new, never part of either and never an empty file.
//!
//! The bytes go to a part file beside the target, under a name no other
//! write uses. The part file is synced, renamed over the target, and the
//! folder is synced so the rename itself is on disk. Part files a killed
//! write left beside the target are removed before the next write of it.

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

/// Whether `pid` names no running process. Only a process known gone has
/// its part files swept: another writer's part file is never taken from it.
fn gone(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: signal 0 only asks whether the process exists.
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    !alive && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Remove the part files earlier writes of `path` left when they were
/// killed: those of a process that is no longer running.
fn sweep(path: &Path, folder: &Path) {
    let mut prefix = std::ffi::OsString::from(".");
    prefix.push(path.file_name().unwrap_or_default());
    prefix.push(".");
    let Some(prefix) = prefix.to_str() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name
            .strip_prefix(prefix)
            .and_then(|r| r.strip_suffix(".part"))
        else {
            continue;
        };
        let Some((pid, count)) = rest.split_once('-') else {
            continue;
        };
        let (Ok(pid), Ok(_)) = (pid.parse::<u32>(), count.parse::<u64>()) else {
            continue;
        };
        if pid != std::process::id() && gone(pid) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Sync `folder`, so the renames, links and removals made in it are on
/// disk, not only the files' bytes.
pub fn sync_folder(folder: &Path) -> std::io::Result<()> {
    File::open(folder)?.sync_all()
}

/// Replace `path` with `bytes`, durably. The folder is made if missing. On
/// an error the target is as it was and no part file is left.
pub fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or(Path::new("."));
    crate::private::create_dir_all(folder)?;
    sweep(path, folder);
    let part = part_of(path);
    let written = (|| {
        let mut file = crate::private::file_options()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&part, path)?;
        // The rename is a change to the folder: without this it can be
        // undone by a power cut even though the file's bytes are safe.
        sync_folder(folder)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Write `bytes` to `path`, durably, only if nothing is there yet: an
/// error of kind `AlreadyExists` otherwise, and the file there is left as
/// it was. The file appears whole or not at all, so two writers can each
/// claim a name of their own without either losing its bytes.
pub fn create_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    create_new_then(path, bytes, |p| std::fs::remove_file(p), sync_folder)
}

/// `create_new`, tidying with `remove` and `sync` once the file is linked
/// in place. Their failure is logged, never returned: the file is saved,
/// so a caller that retries must not save the bytes twice.
fn create_new_then(
    path: &Path,
    bytes: &[u8],
    remove: impl Fn(&Path) -> std::io::Result<()>,
    sync: impl Fn(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or(Path::new("."));
    crate::private::create_dir_all(folder)?;
    let part = part_of(path);
    let written = (|| {
        let mut file = crate::private::file_options()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // A link, unlike a rename, never replaces what is there.
        std::fs::hard_link(&part, path)
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    if let Err(error) = remove(&part) {
        crate::log::line(&format!(
            "durable: a part file was left beside a saved file ({error})"
        ));
    }
    if let Err(error) = sync(folder) {
        crate::log::line(&format!(
            "durable: a saved file's folder could not be synced ({error})"
        ));
    }
    Ok(())
}

/// Remove every part file in `folder` that a write killed part way left
/// behind: those of a process that is no longer running, whatever their
/// target.
pub fn sweep_folder(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(tag) = name
            .strip_prefix('.')
            .and_then(|r| r.strip_suffix(".part"))
            .and_then(|r| r.rsplit_once('.'))
            .map(|(_, tag)| tag)
        else {
            continue;
        };
        let Some((pid, count)) = tag.split_once('-') else {
            continue;
        };
        let (Ok(pid), Ok(_)) = (pid.parse::<u32>(), count.parse::<u64>()) else {
            continue;
        };
        if pid != std::process::id() && gone(pid) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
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

    #[cfg(unix)]
    #[test]
    fn what_is_written_and_the_folders_made_for_it_are_the_users_only() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let replaced = dir.path().join("a").join("list.json");
        write(&replaced, b"one").unwrap();
        write(&replaced, b"two").unwrap();
        let claimed = dir.path().join("b").join("c").join("report.json");
        create_new(&claimed, b"one").unwrap();
        for folder in ["a", "b", "b/c"] {
            assert_eq!(mode(&dir.path().join(folder)), 0o700, "{folder}");
        }
        assert_eq!(mode(&replaced), 0o600);
        assert_eq!(mode(&claimed), 0o600);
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
    fn a_killed_writes_part_file_is_swept_and_a_live_ones_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        // No process has this pid: its writer was killed mid-write.
        let dead = format!(".list.json.{}-0.part", i32::MAX);
        // The parent of this test is running: its write may be under way.
        // SAFETY: getppid has no preconditions.
        let parent = unsafe { libc::getppid() };
        let live = format!(".list.json.{parent}-3.part");
        let ours = format!(".list.json.{}-999999.part", std::process::id());
        let other = format!(".notes.json.{}-0.part", i32::MAX);
        for name in [&dead, &live, &ours, &other] {
            std::fs::write(dir.path().join(name), b"part").unwrap();
        }
        write(&path, b"new").unwrap();
        let mut want = vec![live, ours, other, "list.json".to_string()];
        want.sort();
        assert_eq!(names(dir.path()), want);
    }

    #[test]
    fn a_new_file_never_replaces_one_already_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        create_new(&path, b"first").unwrap();
        let again = create_new(&path, b"second").unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        assert_eq!(names(dir.path()), ["report.json"]);
    }

    #[test]
    fn a_folder_sweep_takes_dead_writers_part_files_of_any_target() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: getppid has no preconditions.
        let parent = unsafe { libc::getppid() };
        let dead = format!(".a-1.json.{}-0.part", i32::MAX);
        let other = format!(".b.json.{}-7.part", i32::MAX);
        let live = format!(".c.json.{parent}-3.part");
        let plain = "kept.part".to_string();
        for name in [&dead, &other, &live, &plain] {
            std::fs::write(dir.path().join(name), b"part").unwrap();
        }
        sweep_folder(dir.path());
        let mut want = vec![live, plain];
        want.sort();
        assert_eq!(names(dir.path()), want);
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

    #[test]
    fn a_linked_file_counts_as_saved_when_tidying_after_it_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        let fails = |_: &Path| Err(std::io::Error::other("held"));
        create_new_then(&path, b"once", fails, fails).expect("saved, so Ok");
        assert_eq!(std::fs::read(&path).unwrap(), b"once");
        let again = create_new(&path, b"twice").unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"once");
    }
}
