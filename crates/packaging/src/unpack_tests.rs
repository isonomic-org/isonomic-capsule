// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Archives built here, in memory, with entries written byte for byte (the
//! archive builder itself refuses to write the bad ones).

use super::*;

enum Kind {
    File(&'static [u8]),
    Dir,
    /// A folder with these permissions.
    DirMode(u32),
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
            Kind::Dir | Kind::DirMode(_) => (EntryType::Directory, "", b""),
            Kind::Symlink(to) => (EntryType::Symlink, to, b""),
            Kind::HardLink(to) => (EntryType::Link, to, b""),
            Kind::Fifo => (EntryType::Fifo, "", b""),
        };
        let gnu = header.as_gnu_mut().unwrap();
        gnu.linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_entry_type(entry_type);
        header.set_mode(match kind {
            Kind::DirMode(mode) => *mode,
            Kind::Dir => 0o755,
            _ => 0o644,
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

#[test]
fn a_hard_link_names_an_earlier_file() {
    let earlier = "a hard link must name a file earlier in the archive";
    // A hard link to a link would copy the link itself to a place where it
    // leads somewhere else: here, from `pkg/` three levels up, out.
    refused(
        &[
            ("pkg/", Kind::Dir),
            ("pkg/d/", Kind::Dir),
            ("pkg/d/e/", Kind::Dir),
            ("pkg/d/e/up", Kind::Symlink("../../..")),
            ("pkg/out", Kind::HardLink("pkg/d/e/up")),
        ],
        earlier,
    );
    refused(
        &[
            ("pkg/copy", Kind::HardLink("pkg/file")),
            ("pkg/file", Kind::File(b"x")),
        ],
        earlier,
    );
    refused(
        &[("pkg/", Kind::Dir), ("pkg/copy", Kind::HardLink("pkg"))],
        earlier,
    );
    refused(&[("pkg/self", Kind::HardLink("pkg/self"))], earlier);
    // A file that a later entry replaced with a link is no longer a file.
    refused(
        &[
            ("pkg/a", Kind::File(b"x")),
            ("pkg/a", Kind::Symlink("b")),
            ("pkg/copy", Kind::HardLink("pkg/a")),
        ],
        earlier,
    );
    // A hard link to a hard link to a file is fine.
    let (tmp, result) = unpack(&[
        ("pkg/file", Kind::File(b"x")),
        ("pkg/one", Kind::HardLink("pkg/file")),
        ("./pkg/two", Kind::HardLink("pkg/one")),
    ]);
    result.unwrap();
    assert_eq!(
        std::fs::read(tmp.path().join("work/pkg/two")).unwrap(),
        b"x"
    );
}

/// Unpack without the first pass, as when a file system makes two names one
/// in a way the first pass did not foresee: only the walk afterwards stands.
fn walked(entries: &[(&str, Kind)]) -> (tempfile::TempDir, Result<(), String>) {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("outside"), b"kept").unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let result = unpack_and_walk(&raw(entries), &work);
    (tmp, result)
}

#[test]
fn the_walk_afterwards_refuses_a_link_that_leads_out() {
    let cases: &[&[(&str, Kind)]] = &[
        &[("pkg/", Kind::Dir), ("pkg/lib", Kind::Symlink("../.."))],
        &[("lib", Kind::Symlink("/etc"))],
        &[("pkg/", Kind::Dir), ("pkg/x", Kind::Symlink("d/../.."))],
        // The same hard link to a link as above, now caught by the walk.
        &[
            ("pkg/", Kind::Dir),
            ("pkg/d/", Kind::Dir),
            ("pkg/d/e/", Kind::Dir),
            ("pkg/d/e/up", Kind::Symlink("../../..")),
            ("pkg/f", Kind::File(b"x")),
            ("pkg/out", Kind::HardLink("pkg/d/e/up")),
        ],
    ];
    for entries in cases {
        let (tmp, result) = walked(entries);
        let error = result.expect_err("refused");
        assert!(error.contains("outside the archive's folder"), "{error}");
        // What was unpacked is gone again; nothing outside was touched.
        let work = tmp.path().join("work");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0, "{error}");
        assert_eq!(std::fs::read(tmp.path().join("outside")).unwrap(), b"kept");
    }
}

/// A refused archive is removed again even when it made a folder of its
/// own that cannot be read or changed.
#[test]
fn a_refused_archive_is_removed_with_its_shut_folders() {
    let (tmp, result) = walked(&[
        ("pkg/", Kind::Dir),
        ("pkg/shut/", Kind::Dir),
        ("pkg/shut/inner/", Kind::Dir),
        ("pkg/shut/inner/a", Kind::File(b"a")),
        ("pkg/shut/inner/", Kind::DirMode(0o000)),
        ("pkg/shut/", Kind::DirMode(0o300)),
        ("pkg/lib", Kind::Symlink("../..")),
    ]);
    result.expect_err("refused");
    let work = tmp.path().join("work");
    let left: Vec<_> = std::fs::read_dir(&work).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(std::fs::read(tmp.path().join("outside")).unwrap(), b"kept");
}

/// A folder swapped for a link to a folder outside after it was looked at
/// is removed as the link: the folder outside keeps its mode and its files.
#[test]
fn emptying_never_follows_a_folder_swapped_for_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let outside = tmp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("kept"), b"kept").unwrap();
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o750)).unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir_all(work.join("pkg/inner")).unwrap();
    std::fs::write(work.join("pkg/inner/a"), b"a").unwrap();
    let dir = Dir::open_ambient_dir(&work, cap_std::ambient_authority()).unwrap();
    let swap = |name: &str| {
        if name == "pkg" {
            std::fs::rename(work.join("pkg"), tmp.path().join("moved")).unwrap();
            std::os::unix::fs::symlink(&outside, work.join("pkg")).unwrap();
        }
    };
    empty_in(&dir, &swap);
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
    let mode = std::fs::symlink_metadata(&outside)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o750);
    assert_eq!(std::fs::read(outside.join("kept")).unwrap(), b"kept");
    assert_eq!(
        std::fs::read(tmp.path().join("moved/inner/a")).unwrap(),
        b"a"
    );
}

#[test]
fn the_walk_afterwards_keeps_links_that_stay_inside() {
    let (tmp, result) = walked(&[
        ("pkg/", Kind::Dir),
        ("pkg/lib/", Kind::Dir),
        ("pkg/lib/libx.1.so", Kind::File(b"lib")),
        ("pkg/lib/libx.so", Kind::Symlink("libx.1.so")),
        ("pkg/bin/", Kind::Dir),
        ("pkg/bin/lib", Kind::Symlink("../lib")),
        ("pkg/root", Kind::Symlink("..")),
        ("pkg/dangling", Kind::Symlink("../nothing/here")),
    ]);
    result.unwrap();
    let work = tmp.path().join("work");
    assert!(work.join("pkg/root").is_symlink());
    assert_eq!(
        std::fs::read(work.join("pkg/bin/lib/libx.so")).unwrap(),
        b"lib"
    );
}

/// On a file system that ignores case, `q/D` and `q/d` are one name, so a
/// link written below `q/d` is written through the link `q/D`.
#[cfg(target_os = "macos")]
#[test]
fn names_that_differ_only_in_case_are_one_name_on_macos() {
    refused(
        &[
            ("q/", Kind::Dir),
            ("q/D", Kind::Symlink("..")),
            ("q/d/L", Kind::Symlink("../..")),
        ],
        "it sits below a link in the same archive",
    );
    let (tmp, result) = walked(&[
        ("q/", Kind::Dir),
        ("q/D", Kind::Symlink("..")),
        ("q/d/L", Kind::Symlink("../..")),
    ]);
    // Either the unpacker or the walk afterwards refuses it.
    result.expect_err("refused");
    let work = tmp.path().join("work");
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_new_file_replaces_a_link_and_leaves_its_target_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("target");
    std::fs::write(&target, b"kept").unwrap();
    let path = tmp.path().join("written");
    std::os::unix::fs::symlink(&target, &path).unwrap();
    write_new(&path, "new").unwrap();
    assert!(!path.is_symlink());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
}
