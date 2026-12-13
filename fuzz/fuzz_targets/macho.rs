// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading Mach-O headers: the architectures a file holds and the oldest
//! macOS each slice says it runs on, from any bytes, and the minimum
//! macOS version as text. Nothing panics; the architectures found are
//! never more than the header has room for; a version shown parses back
//! to itself.

#![no_main]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use packaging::macho::archs;
use packaging::minos::{minimums, too_new, MacVersion};

fn file() -> &'static Path {
    static FILE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, path) = FILE.get_or_init(|| {
        let shm = Path::new("/dev/shm");
        let dir = if shm.is_dir() {
            tempfile::tempdir_in(shm)
        } else {
            tempfile::tempdir()
        }
        .unwrap();
        let path = dir.path().join("binary");
        (dir, path)
    });
    path
}

fuzz_target!(|data: &[u8]| {
    let found = archs(data);
    if data.len() >= 8 {
        assert!(found.len() <= 1 + (data.len() - 8) / 20, "{}", found.len());
    } else {
        assert!(found.is_empty());
    }
    if let Some(version) = MacVersion::parse(&String::from_utf8_lossy(data)) {
        assert_eq!(MacVersion::parse(&version.to_string()), Some(version));
    }
    let path = file();
    std::fs::write(path, data).unwrap();
    if let Ok(slices) = minimums(path) {
        assert!(slices.len() <= 64, "{}", slices.len());
        let newer = too_new(path, MacVersion(0, 0)).unwrap();
        assert!(newer.len() <= slices.len());
    }
});
