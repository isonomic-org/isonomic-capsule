// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Invariant 6 over generated folders: whatever the folders, links and
//! paths, a read through the file service returns only what is inside the
//! linked folder, and exactly the file the path names there (the very file
//! the system resolves the path to). Generated paths through the harness's
//! resolver never reach anything outside either. Hermetic: temporary
//! folders, the in-memory key store.

mod files_bench;

use std::path::{Component, Path, PathBuf};

use files_bench::{at, search, Bench, CHAT, SECRET};
use harness_core::AppId;
use harness_toolkit::files::contract::wait;
use harness_toolkit::files::{resolve, FileSystem};
use isonomic_proto::permissions::FolderAccess;
use proptest::prelude::*;

/// A name only places outside the folder have.
const OUTSIDE_NAME: &str = "zzout";

#[derive(Clone, Debug)]
enum Node {
    Dir,
    File,
    /// A link: from where it stands, the folder's root, the folder beside
    /// it whose name starts with the folder's, or the place outside.
    Link(u8, Vec<&'static str>),
}

fn name() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["a", "b", "c"])
}

fn step() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["a", "b", "c", "..", ".", OUTSIDE_NAME])
}

fn node() -> impl Strategy<Value = (Vec<&'static str>, Node)> {
    let kind = prop_oneof![
        Just(Node::Dir),
        Just(Node::File),
        (0u8..4, prop::collection::vec(step(), 0..5)).prop_map(|(from, to)| Node::Link(from, to)),
    ];
    (prop::collection::vec(name(), 1..4), kind)
}

/// Make the generated nodes under the linked folder `root`; one that
/// cannot be made (its parent is a file) is left out.
fn build(root: &Path, nodes: &[(Vec<&'static str>, Node)]) {
    let beside = PathBuf::from(format!("{}er", root.display()));
    let outside = root.parent().unwrap().parent().unwrap().join("outside");
    for (path, node) in nodes {
        let at = root.join(path.join("/"));
        let parent = at.parent().unwrap();
        let _ = std::fs::create_dir_all(parent);
        // Nothing is made through a link: only where the parent really is
        // inside, and never over a name already there.
        let real = std::fs::canonicalize(parent);
        if !real.is_ok_and(|p| inside(root, &p)) {
            continue;
        }
        let _ = match node {
            Node::Dir => std::fs::create_dir(&at),
            Node::File => std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&at)
                .and_then(|mut f| std::io::Write::write_all(&mut f, path.join("/").as_bytes())),
            Node::Link(from, to) => {
                let to = to.join("/");
                let target = match from {
                    0 => PathBuf::from(if to.is_empty() { "." } else { &to }),
                    1 => root.join(&to),
                    2 => beside.join(&to),
                    _ => outside.join(&to),
                };
                std::os::unix::fs::symlink(target, &at)
            }
        };
    }
}

/// Whether `path` is `root` or inside it, by whole names.
fn inside(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root)
        .is_ok_and(|rest| rest.components().all(|c| matches!(c, Component::Normal(_))))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        // The same cases on every run: a failure shows again on a rerun.
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x1505_2026),
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_read_returns_only_the_file_the_path_names_inside_the_folder(
        nodes in prop::collection::vec(node(), 0..10),
        paths in prop::collection::vec(prop::collection::vec(step(), 0..6), 1..8),
    ) {
        let b = Bench::new();
        let id = b.link(CHAT, "Design", FolderAccess::Read);
        let root = b.folder("Design");
        // Beside the folder: one whose name starts with the folder's, and
        // a place outside; both hold the secret under the outside name.
        for beside in [PathBuf::from(format!("{}er", root.display())), b.base().join("outside")] {
            for sub in ["", "a", "b"] {
                let dir = beside.join(sub);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(OUTSIDE_NAME), SECRET).unwrap();
            }
        }
        build(&root, &nodes);
        for steps in paths {
            let path = steps.join("/");
            let place = at(CHAT, &id, "Design", &path);
            if let Ok(text) = wait(b.files.read(&place, 1 << 16)) {
                prop_assert!(!text.contains(SECRET), "{path} read from outside");
                let real = std::fs::canonicalize(root.join(&path)).unwrap();
                prop_assert!(inside(&root, &real), "{path} is {real:?}");
                prop_assert_eq!(std::fs::read_to_string(&real).unwrap(), text);
            }
            if let Ok(listed) = wait(b.files.list(&place)) {
                prop_assert!(listed.iter().all(|e| e.name != OUTSIDE_NAME), "{path}");
                let real = std::fs::canonicalize(root.join(&path)).unwrap();
                prop_assert!(inside(&root, &real), "{path} is {real:?}");
            }
            for text in [false, true] {
                let hits = wait(search(&b.files, &place, "zz", text)).unwrap_or_default();
                prop_assert!(hits.iter().all(|h| !h.path.contains(OUTSIDE_NAME)), "{path}");
                let lines = wait(search(&b.files, &place, "SECRET", true)).unwrap_or_default();
                prop_assert!(lines.is_empty(), "{path}");
            }
        }
    }

    /// Generated paths, as a model might write them, through the harness's
    /// resolver and then the service: nothing outside is ever read.
    #[test]
    fn generated_paths_never_read_outside(
        raw in "(Design|design|/|~|\\.\\.|C:)?([/\\\\]?(\\.\\.|\\.|a|zzout|outside|Designer|\\x00| ))*",
    ) {
        let b = Bench::new();
        b.link(CHAT, "Design", FolderAccess::Read);
        b.symlink("Design", "a", "../../outside");
        b.symlink("Design", "zzout", "a/secret.txt");
        let app = AppId::from(CHAT);
        let linked = b.files.linked(&app);
        if let Ok(place) = resolve(&app, &linked, &raw) {
            if let Ok(text) = wait(b.files.read(&place, 1 << 16)) {
                prop_assert!(!text.contains(SECRET), "{raw}");
            }
            if let Ok(listed) = wait(b.files.list(&place)) {
                prop_assert!(listed.iter().all(|e| e.name != "secret.txt"), "{raw}");
            }
        }
    }
}
