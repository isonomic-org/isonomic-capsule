// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Blob writes on a full disk. The disk is not filled: this test binary
//! runs itself again as a child whose file size limit (`RLIMIT_FSIZE`)
//! stops a blob part way through its second chunk, with `SIGXFSZ` ignored,
//! so the write fails with `EFBIG` as one to a full disk fails with
//! `ENOSPC`. A failed write must say so and must not move the blob's
//! `written` count; once there is room, the write resumes at that count.
//!
//! `blob_low_disk_child` is not a test of its own: the parent runs this
//! binary again with it as the child.

use std::path::Path;
use std::process::Command;

use broker::Blobs;
use capsule_core::CapsulePaths;
use isonomic_proto::blobs::CHUNK_BYTES;
use isonomic_proto::{Bytes, Call, ErrorCode, Reply};

const CHILD_ROLE: &str = "ISONOMIC_TEST_BLOB_LOW_DISK";
/// Room for the first chunk and half the second.
const LIMIT: u64 = CHUNK_BYTES + CHUNK_BYTES / 2;
const SIZE: u64 = CHUNK_BYTES * 3;

/// Bytes that differ by position, so a misplaced chunk shows.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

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

fn chunk(handle: &str, n: u64, bytes: &[u8]) -> Call {
    let at = (n * CHUNK_BYTES) as usize;
    let end = (at + CHUNK_BYTES as usize).min(bytes.len());
    Call::BlobsWrite {
        handle: handle.to_string(),
        offset: at as u64,
        data: Bytes(bytes[at..end].to_vec()),
    }
}

fn written(blobs: &Blobs, handle: &str) -> u64 {
    let info = blobs.answer(
        None,
        Call::BlobsInfo {
            handle: handle.to_string(),
        },
    );
    match info {
        Ok(Reply::Blob(info)) => info.written,
        other => panic!("no info for {handle}: {other:?}"),
    }
}

/// Makes a blob, then writes it until the limit stops it, and tries the
/// failed chunk again. Prints the handle for the parent.
#[test]
#[ignore = "the child of the low disk test"]
fn blob_low_disk_child() {
    let Some(root) = std::env::var_os(CHILD_ROLE) else {
        return;
    };
    let paths = CapsulePaths::new(Path::new(&root));
    let blobs = Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap();
    let bytes = pattern(SIZE as usize);
    let created = blobs.answer(
        None,
        Call::BlobsCreate {
            content_type: "application/octet-stream".into(),
            size: SIZE,
        },
    );
    let Ok(Reply::Blob(info)) = created else {
        panic!("{created:?}")
    };
    let handle = info.handle;
    limit_file_size(LIMIT);

    blobs.answer(None, chunk(&handle, 0, &bytes)).unwrap();
    assert_eq!(written(&blobs, &handle), CHUNK_BYTES);
    for _ in 0..5 {
        let error = blobs.answer(None, chunk(&handle, 1, &bytes)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Internal, "{error:?}");
        let efbig = format!("os error {}", libc::EFBIG);
        assert!(
            error.message.contains(&efbig),
            "not the file's limit: {error:?}"
        );
        assert_eq!(
            written(&blobs, &handle),
            CHUNK_BYTES,
            "a failed write counted"
        );
    }
    // The chunk after it is refused for its offset, and counts nothing.
    let error = blobs.answer(None, chunk(&handle, 2, &bytes)).unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest, "{error:?}");
    assert_eq!(written(&blobs, &handle), CHUNK_BYTES);
    println!("handle {handle}");
}

#[test]
fn a_blob_write_on_a_full_disk_fails_and_counts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    paths.create_dirs().unwrap();
    let exe = std::env::current_exe().unwrap();
    let out = Command::new(exe)
        .args(["--exact", "blob_low_disk_child", "--ignored", "--nocapture"])
        .env_clear()
        .env(CHILD_ROLE, dir.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let handle = stdout
        .lines()
        .find_map(|l| l.strip_prefix("handle "))
        .map(str::to_string);
    let Some(handle) = handle.filter(|_| out.status.success()) else {
        panic!(
            "the child failed: {}\n{stdout}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    // As the next engine finds it: the row still says one chunk, and the
    // bytes it counts are on disk and right.
    let bytes = pattern(SIZE as usize);
    let blobs = Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap();
    assert_eq!(written(&blobs, &handle), CHUNK_BYTES);
    let on_disk = std::fs::read(paths.blobs_dir().join(&handle)).unwrap();
    assert!(on_disk.len() as u64 <= LIMIT, "{} bytes", on_disk.len());
    assert_eq!(
        &on_disk[..CHUNK_BYTES as usize],
        &bytes[..CHUNK_BYTES as usize]
    );

    // With room again, the write resumes at the count and the blob is whole.
    blobs.answer(None, chunk(&handle, 1, &bytes)).unwrap();
    blobs.answer(None, chunk(&handle, 2, &bytes)).unwrap();
    assert_eq!(written(&blobs, &handle), SIZE);
    let on_disk = std::fs::read(paths.blobs_dir().join(&handle)).unwrap();
    assert!(on_disk == bytes, "the resumed blob differs");
}
