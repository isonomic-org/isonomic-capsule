// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The files kit's walk over a real folder tree. A small fixed tree is made
//! once: the linked folder, a sibling whose name starts with the linked
//! folder's, and a folder outside, each with a file the walk must never
//! reach. Each input adds symbolic links where it says, pointing where it
//! says, then walks paths it chooses, as given or as the kit's path parsing
//! turns them into a place. Whatever the walk answers:
//!
//! - what it opened is inside the linked folder, and is what the path it
//!   reports names there;
//! - nothing it opened is version-control metadata or inside it, and the
//!   path it reports names none;
//! - a place the kit protects is protected by the engine's names too.

#![no_main]

use std::collections::HashSet;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use agents::files::guard;
use agents::files::walk::{dir_id, walk, Spot};
use arbitrary::Arbitrary;
use cap_std::fs::Dir;
use harness_core::AppId;
use harness_toolkit::files::{resolve, Linked, Place};
use libfuzzer_sys::fuzz_target;

/// Folders of the linked folder a link may be put in.
const LINK_DIRS: &[&str] = &["", "a", "a/b", "\u{fc}", "empty"];

struct Tree {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    handle: Dir,
    /// Device and file number of everything inside the linked folder.
    inside: HashSet<(u64, u64)>,
    /// The same, for metadata folders and everything inside them.
    vcs: HashSet<(u64, u64)>,
}

fn id(meta: &std::fs::Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

fn collect(path: &Path, in_vcs: bool, tree: &mut Tree) {
    let meta = std::fs::symlink_metadata(path).unwrap();
    tree.inside.insert(id(&meta));
    if in_vcs {
        tree.vcs.insert(id(&meta));
    }
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let vcs = in_vcs || [".git", ".hg", ".svn", ".jj"].contains(&name.as_str());
            collect(&entry.path(), vcs, tree);
        }
    }
}

fn tree() -> &'static Tree {
    static TREE: OnceLock<Tree> = OnceLock::new();
    TREE.get_or_init(|| {
        let shm = Path::new("/dev/shm");
        let dir = if shm.is_dir() {
            tempfile::tempdir_in(shm)
        } else {
            tempfile::tempdir()
        }
        .unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let root = base.join("home/F");
        for sub in ["a/b", ".git/hooks", ".Hg", "\u{fc}", "empty"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        for (file, text) in [
            ("notes.md", "notes"),
            ("a/b/deep.txt", "deep"),
            ("a/AGENTS.md", "instructions"),
            (".git/config", "[core]"),
            (".git/hooks/run", "hook"),
            (".Hg/store", "store"),
            ("\u{fc}/\u{f1}.txt", "text"),
        ] {
            std::fs::write(root.join(file), text).unwrap();
        }
        for out in ["home/Fx", "outside/dir"] {
            std::fs::create_dir_all(base.join(out)).unwrap();
            std::fs::write(base.join(out).join("secret.txt"), "secret").unwrap();
        }
        let handle = Dir::open_ambient_dir(&root, cap_std::ambient_authority()).unwrap();
        let mut tree = Tree {
            _dir: dir,
            base,
            root,
            handle,
            inside: HashSet::new(),
            vcs: HashSet::new(),
        };
        let root = tree.root.clone();
        collect(&root, false, &mut tree);
        tree
    })
}

#[derive(Arbitrary, Debug)]
struct Link {
    dir: u8,
    name: String,
    /// What the target starts from: as written, the linked folder's full
    /// path, or the full path of the folder above it.
    from: u8,
    target: String,
}

#[derive(Arbitrary, Debug)]
struct Walk {
    /// Through the kit's path parsing, or as the place's path itself.
    parsed: bool,
    path: String,
}

#[derive(Arbitrary, Debug)]
struct Input {
    links: Vec<Link>,
    walks: Vec<Walk>,
}

/// One name: no separator, no NUL, never `.` or `..`.
fn one_name(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|c| *c != '/' && *c != '\0')
        .take(32)
        .collect();
    (!name.is_empty() && name != "." && name != "..").then_some(name)
}

fn place(path: String) -> Place {
    Place {
        app: AppId::from("app"),
        folder: "f".into(),
        label: "F".into(),
        read_only: false,
        path,
    }
}

/// What the kit's path parsing makes of `path`, checked.
fn parsed(path: &str) -> Option<Place> {
    let linked = [Linked {
        id: "f".into(),
        label: "F".into(),
        read_only: false,
    }];
    let at = resolve(&AppId::from("app"), &linked, &format!("F/{path}")).ok()?;
    for step in at.path.split('/') {
        assert!(!at.path.is_empty() || step.is_empty());
        if !at.path.is_empty() {
            assert!(!matches!(step, "" | "." | ".."), "{:?}", at.path);
        }
    }
    assert!(!at.path.contains('\\') && !at.path.chars().any(char::is_control));
    Some(at)
}

fn check(tree: &Tree, at: &Place) {
    if at.protected() {
        assert!(guard::path_named(&at.path), "{:?}", at.path);
    }
    let Ok(walked) = walk(&tree.handle, &tree.root, at, &|_| {}) else {
        return;
    };
    let real = &walked.real;
    if !real.is_empty() {
        for step in real.split('/') {
            assert!(!matches!(step, "" | "." | ".."), "{real:?}");
        }
    }
    assert!(!place(real.clone()).in_vcs(), "{real:?}");
    let there = tree.root.join(real);
    let opened = match &walked.spot {
        Spot::Dir(dir) => Some(dir_id(dir).unwrap()),
        Spot::File(file) => Some(id(&file.metadata().unwrap())),
        Spot::Other => None,
        Spot::Missing => {
            let gone = std::fs::symlink_metadata(&there).unwrap_err();
            assert_eq!(gone.kind(), std::io::ErrorKind::NotFound, "{real:?}");
            let parent = there.parent().unwrap();
            let meta = std::fs::symlink_metadata(parent).unwrap();
            assert!(
                meta.is_dir() && tree.inside.contains(&id(&meta)),
                "{real:?}"
            );
            None
        }
    };
    if let Some(opened) = opened {
        assert!(
            tree.inside.contains(&opened),
            "{:?} led out: {real:?}",
            at.path
        );
        assert!(!tree.vcs.contains(&opened), "{:?} opened metadata", at.path);
        let named = std::fs::symlink_metadata(&there).unwrap();
        assert_eq!(id(&named), opened, "{real:?} is not what was opened");
    }
}

fuzz_target!(|input: Input| {
    let tree = tree();
    let mut made = Vec::new();
    for link in input.links.iter().take(8) {
        let Some(name) = one_name(&link.name) else {
            continue;
        };
        let dir = LINK_DIRS[link.dir as usize % LINK_DIRS.len()];
        let target: String = link
            .target
            .chars()
            .filter(|c| *c != '\0')
            .take(256)
            .collect();
        let target = match link.from % 3 {
            0 => PathBuf::from(target),
            1 => PathBuf::from(format!("{}/{target}", tree.root.display())),
            _ => PathBuf::from(format!("{}/{target}", tree.base.join("home").display())),
        };
        let at = tree.root.join(dir).join(&name);
        if symlink(&target, &at).is_ok() {
            made.push(at);
        }
    }
    for w in input.walks.iter().take(8) {
        let path: String = w.path.chars().take(512).collect();
        if w.parsed {
            if let Some(at) = parsed(&path) {
                check(tree, &at);
            }
        } else {
            check(tree, &place(path));
        }
    }
    for at in made {
        std::fs::remove_file(at).unwrap();
    }
});
