// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A full disk, as `durable::write` meets it. The disk is not filled: this
//! test binary runs itself again as a child whose file size limit
//! (`RLIMIT_FSIZE`) is a few KiB, with `SIGXFSZ` ignored, so a write past
//! the limit fails with `EFBIG` as a write to a full disk fails with
//! `ENOSPC`. The parent then checks what the failed writes left behind.
//!
//! `durable_writer_child` is not a test of its own: the parent runs this
//! binary again with it as the child.

use std::path::Path;
use std::process::Command;

use capsule_core::durable;

const CHILD_ROLE: &str = "ISONOMIC_TEST_LOW_DISK";
const LIMIT: u64 = 16 * 1024;
const OLD: &[u8] = b"the list as it was before the disk filled";

/// Cap the size of any file this process writes at `bytes`, and make a
/// write past it fail rather than kill the process.
fn limit_file_size(bytes: u64) {
    // SAFETY: plain system calls on this process's own limits and signal
    // disposition, with a valid struct.
    unsafe {
        assert_ne!(libc::signal(libc::SIGXFSZ, libc::SIG_IGN), libc::SIG_ERR);
        let mut limit: libc::rlimit = std::mem::zeroed();
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit), 0);
        limit.rlim_cur = bytes as libc::rlim_t;
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Writes past the limit, and one under it, then exits. Every write's
/// outcome is checked here; what is left on disk is checked by the parent.
#[test]
#[ignore = "the child of the low disk test"]
fn durable_writer_child() {
    let Some(dir) = std::env::var_os(CHILD_ROLE) else {
        return;
    };
    let dir = Path::new(&dir);
    limit_file_size(LIMIT);
    let big = vec![b'n'; 4 * LIMIT as usize];
    for (name, attempts) in [("list.json", 50), ("fresh.json", 50)] {
        for _ in 0..attempts {
            let error = durable::write(&dir.join(name), &big).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(libc::EFBIG), "{name}: {error}");
        }
    }
    // A write in a folder not made yet fails the same way, folder or not.
    let deep = dir.join("deep").join("list.json");
    assert!(durable::write(&deep, &big).is_err());
    // Under the limit a write still goes through whole.
    durable::write(&dir.join("small.json"), b"small").unwrap();
    println!("child done");
}

fn run_child(dir: &Path) {
    let exe = std::env::current_exe().unwrap();
    let out = Command::new(exe)
        .args([
            "--exact",
            "durable_writer_child",
            "--ignored",
            "--nocapture",
        ])
        .env_clear()
        .env(CHILD_ROLE, dir)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("child done"),
        "the child failed: {}\n{stdout}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_full_disk_leaves_the_old_file_and_no_part_file() {
    let dir = tempfile::tempdir().unwrap();
    durable::write(&dir.path().join("list.json"), OLD).unwrap();
    run_child(dir.path());

    assert_eq!(std::fs::read(dir.path().join("list.json")).unwrap(), OLD);
    assert!(!dir.path().join("fresh.json").exists());
    assert_eq!(
        std::fs::read(dir.path().join("small.json")).unwrap(),
        b"small"
    );
    // `deep` is made before the write fails; nothing is in it.
    assert_eq!(names(dir.path()), ["deep", "list.json", "small.json"]);
    assert!(names(&dir.path().join("deep")).is_empty());

    // With room again, the next write replaces the file whole.
    let big = vec![b'n'; 4 * LIMIT as usize];
    durable::write(&dir.path().join("list.json"), &big).unwrap();
    assert_eq!(std::fs::read(dir.path().join("list.json")).unwrap(), big);
    assert_eq!(names(dir.path()), ["deep", "list.json", "small.json"]);
}
