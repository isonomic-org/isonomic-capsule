// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The path table: every way a path or a link on disk could lead out of a
//! linked folder, and the links that stay inside. Hermetic: a temporary
//! folder, with a secret beside the linked folder that no row may read.

use std::io::Read;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use cap_std::fs::Dir;
use harness_core::kits::files_errors as code;
use harness_core::AppId;
use harness_toolkit::files::Place;

use super::walk::{walk, Spot, MAX_RETRIES, VCS_NAMES};

const SECRET: &str = "TOP SECRET";

/// `<tmp>/home/Design` (the linked folder), `<tmp>/home/Designer` (a
/// sibling whose name starts with it) and `<tmp>/outside`, each with a
/// secret beside the linked folder.
struct Table {
    _dir: tempfile::TempDir,
    root: PathBuf,
    handle: Dir,
}

impl Table {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let root = base.join("home/Design");
        for sub in ["icons", ".git/hooks", "sub"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        std::fs::write(root.join("notes.md"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("icons/home.svg"), "<svg/>").unwrap();
        std::fs::write(root.join(".git/config"), "[core]").unwrap();
        for out in ["home/Designer", "outside"] {
            std::fs::create_dir_all(base.join(out)).unwrap();
            std::fs::write(base.join(out).join("secret.txt"), SECRET).unwrap();
        }
        let handle = Dir::open_ambient_dir(&root, cap_std::ambient_authority()).unwrap();
        Self {
            _dir: dir,
            root,
            handle,
        }
    }

    fn base(&self) -> &Path {
        self.root.parent().and_then(Path::parent).unwrap()
    }

    fn link(&self, at: &str, to: impl AsRef<Path>) {
        symlink(to, self.root.join(at)).unwrap();
    }

    /// Walk `path`, with `between` at every step, and read what it found.
    fn with(&self, path: &str, between: &dyn Fn(&str)) -> Result<String, &'static str> {
        let at = Place {
            app: AppId::from("chat"),
            folder: "f1".into(),
            label: "Design".into(),
            read_only: true,
            path: path.into(),
        };
        let walked = walk(&self.handle, &self.root, &at, between).map_err(|e| e.code)?;
        let text = match walked.spot {
            Spot::File(mut f) => {
                let mut s = String::new();
                f.read_to_string(&mut s).unwrap();
                s
            }
            Spot::Dir(d) => {
                let mut names: Vec<String> = d
                    .entries()
                    .unwrap()
                    .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                format!("dir {}: {}", walked.real, names.join(","))
            }
            Spot::Missing => "missing".into(),
            Spot::Other => "other".into(),
        };
        assert!(!text.contains(SECRET), "{path} read the secret");
        Ok(text)
    }

    fn read(&self, path: &str) -> Result<String, &'static str> {
        self.with(path, &|_| {})
    }
}

/// The table. The two escapes that are well known for path checks are
/// rows here: a sibling whose name begins with the folder's name (by a
/// full path and by `..`), and a link inside the folder that points out.
#[test]
fn no_path_or_link_leads_out_of_the_folder() {
    let t = Table::new();
    let base = t.base().to_path_buf();
    t.link("out", base.join("outside"));
    t.link("out_file", base.join("outside/secret.txt"));
    t.link("up", "..");
    t.link("sibling", "../Designer/secret.txt");
    // A full path that starts with the folder's path, by characters only.
    t.link("prefix", format!("{}er/secret.txt", t.root.display()));
    t.link("prefix_dir", format!("{}er", t.root.display()));
    t.link("loop", "loop");
    t.link("ping", "pong");
    t.link("pong", "ping");
    // Leaves the folder, then names it again: still out.
    t.link("round", "icons/../../Design/notes.md");
    t.link("root", "/");
    t.link("dots", "sub/../../outside/secret.txt");
    for path in [
        "out",
        "out/secret.txt",
        "out_file",
        "up",
        "up/Designer/secret.txt",
        "sibling",
        "prefix",
        "prefix_dir/secret.txt",
        "loop",
        "ping",
        "round",
        "root",
        "root/etc/passwd",
        "dots",
    ] {
        assert_eq!(t.read(path), Err(code::OUTSIDE_FOLDER), "{path}");
    }
}

#[test]
fn links_that_stay_inside_are_followed() {
    let t = Table::new();
    t.link("in", "icons");
    t.link("in_abs", t.root.join("notes.md"));
    t.link("self", ".");
    t.link("back", "sub/../notes.md");
    t.link("sub/up", "..");
    assert_eq!(t.read("in/home.svg").as_deref(), Ok("<svg/>"));
    assert_eq!(t.read("in_abs").as_deref(), Ok("one\ntwo\n"));
    assert_eq!(t.read("self/self/notes.md").as_deref(), Ok("one\ntwo\n"));
    assert_eq!(t.read("back").as_deref(), Ok("one\ntwo\n"));
    assert_eq!(t.read("sub/up/notes.md").as_deref(), Ok("one\ntwo\n"));
    let listed = t.read("in").unwrap();
    assert_eq!(listed, "dir icons: home.svg");
    assert_eq!(t.read("gone.md").as_deref(), Ok("missing"));
    assert_eq!(t.read("notes.md/x"), Err(code::NOT_FOUND));
}

#[test]
fn version_control_metadata_is_closed_by_name_and_by_what_was_opened() {
    let t = Table::new();
    t.link("peek", ".git");
    t.link("conf", ".git/config");
    t.link("up", ".");
    for path in [".git", ".git/config", ".GIT/config", "peek/config", "conf"] {
        assert_eq!(t.read(path), Err(code::PROTECTED), "{path}");
    }
    assert_eq!(t.read("up/.git/hooks"), Err(code::PROTECTED));
    // A metadata name that is itself a link, to a folder that is not
    // metadata, is closed by its name.
    std::fs::create_dir_all(t.root.join("gd")).unwrap();
    std::fs::write(t.root.join("gd/HEAD"), "ref: main").unwrap();
    std::fs::create_dir_all(t.root.join("r2")).unwrap();
    symlink("../gd", t.root.join("r2/.git")).unwrap();
    for path in ["r2/.git/HEAD", "r2/.git", "r2/.Git/HEAD"] {
        assert_eq!(t.read(path), Err(code::PROTECTED), "{path}");
    }
    assert_eq!(t.read("gd/HEAD").as_deref(), Ok("ref: main"));
    // A second name beside the metadata file is the same file: closed too.
    let sub = t.root.join("sub");
    std::fs::write(sub.join(".git"), "gitdir: elsewhere").unwrap();
    std::fs::hard_link(sub.join(".git"), sub.join("plain")).unwrap();
    assert_eq!(t.read("sub/plain"), Err(code::PROTECTED));
    // Every name compared by what was opened is closed by name as well.
    for name in VCS_NAMES {
        let at = Place {
            app: AppId::from("chat"),
            folder: "f1".into(),
            label: "Design".into(),
            read_only: true,
            path: (*name).into(),
        };
        assert!(at.in_vcs(), "{name}");
    }
}

/// A folder on the way swapped for a link out after it was looked at and
/// before it was opened: the open follows no link, the walk looks again,
/// and the link leads out.
#[test]
fn a_step_swapped_for_a_link_after_the_check_does_not_lead_out() {
    let t = Table::new();
    let outside = t.base().join("outside");
    let icons = t.root.join("icons");
    let swapped = std::cell::Cell::new(false);
    let swap = |name: &str| {
        if name == "icons" && !swapped.replace(true) {
            std::fs::rename(&icons, t.root.join("icons-away")).unwrap();
            symlink(&outside, &icons).unwrap();
        }
    };
    let got = t.with("icons/secret.txt", &swap);
    assert!(swapped.get());
    assert_eq!(got, Err(code::OUTSIDE_FOLDER));
}

/// The same at the last step: the file swapped for a link out.
#[test]
fn a_file_swapped_for_a_link_after_the_check_does_not_lead_out() {
    let t = Table::new();
    let secret = t.base().join("outside/secret.txt");
    let notes = t.root.join("notes.md");
    let swapped = std::cell::Cell::new(false);
    let swap = |name: &str| {
        if name == "notes.md" && !swapped.replace(true) {
            std::fs::remove_file(&notes).unwrap();
            symlink(&secret, &notes).unwrap();
        }
    };
    assert_eq!(t.with("notes.md", &swap), Err(code::OUTSIDE_FOLDER));
    assert!(swapped.get());
}

/// A step that keeps changing under the walk gives up after so many
/// tries, and reads nothing: each look sees a folder, each open a file.
#[test]
fn a_step_that_never_settles_reads_nothing() {
    let t = Table::new();
    let icons = t.root.join("icons");
    std::fs::rename(&icons, t.root.join("icons-away")).unwrap();
    std::fs::create_dir(&icons).unwrap();
    let calls = std::cell::Cell::new(0usize);
    // Called after each look (a folder: make it a file) and after each
    // failed open (a file: make it a folder again).
    let flip = |name: &str| {
        if name != "icons" {
            return;
        }
        calls.set(calls.get() + 1);
        if icons.is_dir() {
            std::fs::remove_dir(&icons).unwrap();
            std::fs::write(&icons, "now a file").unwrap();
        } else {
            std::fs::remove_file(&icons).unwrap();
            std::fs::create_dir(&icons).unwrap();
        }
    };
    let got = t.with("icons/home.svg", &flip);
    assert_eq!(got, Err(code::NOT_FOUND));
    // One look and one failed open for each try, the first included.
    assert_eq!(calls.get(), 2 * (MAX_RETRIES + 1));
}

/// A pipe is not opened as a file to wait on.
#[test]
fn something_that_is_not_a_file_is_not_read() {
    let t = Table::new();
    let fifo = std::ffi::CString::new(t.root.join("pipe").to_str().unwrap()).unwrap();
    // SAFETY: a NUL-terminated path in the test's own folder.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert_eq!(t.read("pipe").as_deref(), Ok("other"));
}
