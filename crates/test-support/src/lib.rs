// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Helpers the engine's tests share.
//!
//! Stand-in programs are written by a short-lived child process. A file
//! written here and run at once can fail with "text file busy": while this
//! process holds the file open for writing, a fork on another test thread
//! inherits that descriptor until it execs, and the kernel refuses to run a
//! file someone may still be writing. Writing from a child keeps the
//! descriptor out of this process altogether.

pub mod bound;
pub mod model_server;
pub mod provider;
pub mod standin_server;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Write `body` to `path` and make it executable.
pub fn write_executable(path: &Path, body: impl AsRef<[u8]>) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("start the writer");
    child
        .stdin
        .take()
        .expect("writer stdin")
        .write_all(body.as_ref())
        .expect("write the stand-in");
    assert!(child.wait().expect("writer").success(), "write {path:?}");
}

/// Copy the program at `from` to `to`, executable.
pub fn copy_executable(from: &Path, to: &Path) {
    let status = Command::new("/bin/sh")
        .args(["-c", "cat \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh"])
        .arg(from)
        .arg(to)
        .status()
        .expect("start the copier");
    assert!(status.success(), "copy {from:?} to {to:?}");
}

/// A checksum for a test model `id`: 64 lower-case hex digits, the same for
/// the same id and different for different ids, so a test catalogue's
/// entries are never taken for the same weights. Not a real SHA-256.
pub fn fake_sha256(id: &str) -> String {
    (0u64..4)
        .map(|seed| {
            let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325 ^ seed, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
            format!("{hash:016x}")
        })
        .collect()
}
