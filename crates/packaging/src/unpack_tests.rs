// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Archives built here, in memory, with entries written byte for byte (the
//! archive builder itself refuses to write the bad ones).

use super::*;

enum Kind {
    File(&'static [u8]),
    Dir,
    Symlink(&'static str),
    HardLink(&'static str),
    Fifo,
}

fn raw(entries: &[(&str, Kind)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (path, kind) in entries {
        let mut header = tar::Header::new_gnu();
        let gnu = header.as_gnu_mut().unwrap();
        gnu.name[..path.len()].copy_from_slice(path.as_bytes());
        let (entry_type, link, data): (_, &str, &[u8]) = match kind {
            Kind::File(data) => (EntryType::Regular, "", data),
            Kind::Dir => (EntryType::Directory, "", b""),
            Kind::Symlink(to) => (EntryType::Symlink, to, b""),
            Kind::HardLink(to) => (EntryType::Link, to, b""),
            Kind::Fifo => (EntryType::Fifo, "", b""),
        };
        let gnu = header.as_gnu_mut().unwrap();
        gnu.linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_entry_type(entry_type);
        header.set_mode(if entry_type == EntryType::Directory {
            0o755
        } else {
            0o644
        });
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append(&header, data).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

/// Unpack into `<tmp>/work`, with a file of the user's beside it that no
/// archive may reach.
fn unpack(entries: &[(&str, Kind)]) -> (tempfile::TempDir, Result<(), String>) {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("outside"), b"kept").unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let result = unpack_tar_gz(&raw(entries), &work);
    (tmp, result)
}

fn refused(entries: &[(&str, Kind)], needle: &str) {
    let (tmp, result) = unpack(entries);
    let error = result.expect_err("refused");
    assert!(error.contains(needle), "{error}");
    // Nothing was unpacked at all, and nothing outside was touched.
    let work = tmp.path().join("work");
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0, "{error}");
    assert_eq!(std::fs::read(tmp.path().join("outside")).unwrap(), b"kept");
}

#[test]
fn a_plain_archive_with_inner_links_unpacks() {
    let (tmp, result) = unpack(&[
        ("pkg/", Kind::Dir),
        ("pkg/lib/", Kind::Dir),
        ("pkg/lib/libx.1.so", Kind::File(b"lib")),
        ("pkg/lib/libx.so", Kind::Symlink("libx.1.so")),
        ("pkg/bin/", Kind::Dir),
        ("pkg/bin/tool", Kind::File(b"tool")),
        ("pkg/bin/lib", Kind::Symlink("../lib")),
        ("pkg/bin/tool2", Kind::HardLink("pkg/bin/tool")),
        ("./pkg/README", Kind::File(b"read me")),
    ]);
    result.unwrap();
    let work = tmp.path().join("work");
    assert_eq!(std::fs::read(work.join("pkg/lib/libx.so")).unwrap(), b"lib");
    assert_eq!(std::fs::read(work.join("pkg/bin/tool2")).unwrap(), b"tool");
    assert!(work.join("pkg/bin/lib").is_symlink());
    assert_eq!(std::fs::read(work.join("pkg/README")).unwrap(), b"read me");
}

#[test]
fn paths_that_leave_the_folder_are_refused() {
    let escape = "its path leaves the archive's folder";
    refused(
        &[("ok", Kind::File(b"x")), ("../outside", Kind::File(b"x"))],
        escape,
    );
    refused(&[("pkg/../../outside", Kind::File(b"x"))], escape);
    refused(&[("/tmp/absolute", Kind::File(b"x"))], escape);
}

#[test]
fn links_that_point_outside_are_refused() {
    let outside = "outside the archive's folder";
    refused(&[("pkg/lib", Kind::Symlink("/etc"))], outside);
    refused(&[("lib", Kind::Symlink("../outside"))], outside);
    refused(&[("pkg/lib", Kind::Symlink("../../outside"))], outside);
    // Climbing back down again after climbing out counts as out.
    refused(&[("pkg/lib", Kind::Symlink("../../work/pkg"))], outside);
    // A `..` after a name could climb out through another link.
    refused(&[("pkg/here", Kind::Symlink("x/../.."))], outside);
    refused(&[("pkg/copy", Kind::HardLink("../outside"))], outside);
    refused(&[("pkg/copy", Kind::HardLink("/etc/hosts"))], outside);
}

#[test]
fn nothing_is_written_through_a_link() {
    let below = "it sits below a link in the same archive";
    // Even a link that points inside: the file would land wherever it leads.
    refused(
        &[
            ("pkg/", Kind::Dir),
            ("pkg/up", Kind::Symlink(".")),
            ("pkg/up/file", Kind::File(b"x")),
        ],
        below,
    );
    // Whichever order the two come in.
    refused(
        &[
            ("pkg/lib/file", Kind::File(b"x")),
            ("pkg/lib", Kind::Symlink("other")),
        ],
        below,
    );
}

#[test]
fn devices_and_pipes_are_refused() {
    refused(
        &[("pkg/pipe", Kind::Fifo)],
        "only files, directories and links",
    );
}

#[cfg(unix)]
#[test]
fn a_lookup_through_a_link_must_stay_inside() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::write(root.join("bin/real"), b"x").unwrap();
    std::fs::write(tmp.path().join("outside"), b"x").unwrap();
    std::os::unix::fs::symlink("real", root.join("bin/inner")).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("outside"), root.join("bin/outer")).unwrap();
    let inner = resolve_inside(&root, &root.join("bin/inner")).unwrap();
    assert!(inner.ends_with("root/bin/real"));
    let error = resolve_inside(&root, &root.join("bin/outer")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}
