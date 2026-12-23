// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Changes raced at fixed points: a step of the path swapped for a link
//! between the look and the use, a destination that appears after the
//! check, and the engine stopped in the middle of a write (a child
//! process killed at a fixed point, then the file is either the old one
//! or the new one). Each interleaving is driven by the service's hooks at
//! its fixed points; no timing decides an outcome.

mod files_bench;

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use agents::files::Step;
use files_bench::{at, Bench, CHAT, SECRET};
use harness_core::kits::files_errors as code;
use harness_core::{AppId, CallId, SessionId};
use harness_toolkit::files::contract::wait;
use harness_toolkit::files::{ChangeId, FileSystem};
use isonomic_proto::permissions::FolderAccess;

fn call(n: u32) -> ChangeId {
    ChangeId {
        session: SessionId::from("s1"),
        call: CallId::from(format!("cal_{n:04}").as_str()),
    }
}

fn design() -> (Bench, String) {
    let b = Bench::new();
    let id = b.link(CHAT, "Design", FolderAccess::ReadWrite);
    b.allow_changes(CHAT, &id, "Design");
    b.put("Design", "notes.md", b"old");
    b.put("Design", "sub/inner.md", b"inner");
    (b, id)
}

/// Run `then` once, the first time `step` is reached.
fn once_at(step: Step<'static>, then: impl FnOnce() + Send + 'static) -> impl Fn(Step<'_>) {
    let then = Mutex::new(Some(then));
    move |now: Step<'_>| {
        if now == step {
            if let Some(then) = then.lock().unwrap().take() {
                then();
            }
        }
    }
}

fn secret(b: &Bench) -> Vec<u8> {
    std::fs::read(b.base().join("outside/secret.txt")).unwrap()
}

/// A step swapped for a link out after it was looked at: the open finds
/// the link and refuses it, and nothing outside is changed.
#[test]
fn a_step_swapped_for_a_link_between_the_look_and_the_use_leads_nowhere() {
    let (b, id) = design();
    let root = b.folder("Design");
    let outside = b.base().join("outside");
    let swap = {
        let (root, outside) = (root.clone(), outside.clone());
        move || {
            std::fs::rename(root.join("sub"), root.join("sub.away")).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("sub")).unwrap();
        }
    };
    let fs = b.another().at_each_step(once_at(Step::Looked("sub"), swap));
    let place = at(CHAT, &id, "Design", "sub/secret.txt");
    let refused = wait(fs.write(&place, "changed", false, None, &call(1)));
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(secret(&b), SECRET.as_bytes());
    assert!(!outside.join("inner.md").exists());
}

/// The file swapped for a link out after what it held was kept: the
/// write refuses, and the file the link names is untouched.
#[test]
fn a_file_swapped_for_a_link_before_the_rename_is_not_written_through() {
    let (b, id) = design();
    let root = b.folder("Design");
    let target = b.base().join("outside/secret.txt");
    let swap = {
        let root = root.clone();
        move || {
            std::fs::remove_file(root.join("notes.md")).unwrap();
            std::os::unix::fs::symlink(&target, root.join("notes.md")).unwrap();
        }
    };
    let fs = b.another().at_each_step(once_at(Step::Written, swap));
    let notes = at(CHAT, &id, "Design", "notes.md");
    let refused = wait(fs.write(&notes, "changed", false, None, &call(1)));
    assert_eq!(refused.unwrap_err().code, code::NOT_FOUND);
    assert_eq!(secret(&b), SECRET.as_bytes());
    // Nothing was left beside it, and nothing kept for an undo.
    let names: Vec<String> = b.snapshot("Design").into_iter().map(|e| e.0).collect();
    assert_eq!(names, ["notes.md", "sub", "sub/inner.md"]);
    wait(fs.undo(&AppId::from(CHAT), &call(1))).unwrap();
    assert_eq!(secret(&b), SECRET.as_bytes());
}

/// The folder a write is going into moved away and replaced by a link
/// out once the write holds it: the write lands in the folder it holds,
/// still inside, never through the link.
#[test]
fn a_folder_moved_away_while_held_keeps_the_write_inside() {
    let (b, id) = design();
    let root = b.folder("Design");
    let outside = b.base().join("outside");
    let swap = {
        let (root, outside) = (root.clone(), outside.clone());
        move || {
            std::fs::rename(root.join("sub"), root.join("sub.away")).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("sub")).unwrap();
        }
    };
    let fs = b.another().at_each_step(once_at(Step::Kept, swap));
    let place = at(CHAT, &id, "Design", "sub/inner.md");
    wait(fs.write(&place, "new", false, None, &call(1))).unwrap();
    assert_eq!(
        std::fs::read(root.join("sub.away/inner.md")).unwrap(),
        b"new"
    );
    assert!(!outside.join("inner.md").exists());
    assert_eq!(secret(&b), SECRET.as_bytes());
}

/// A destination that appears after the check is never replaced, for a
/// move and for a new file alike.
#[test]
fn a_destination_that_appears_after_the_check_is_never_replaced() {
    let (b, id) = design();
    let root = b.folder("Design");
    let appear = {
        let root = root.clone();
        move || std::fs::write(root.join("moved.md"), b"appeared").unwrap()
    };
    let fs = b.another().at_each_step(once_at(Step::Moving, appear));
    let (notes, moved) = (
        at(CHAT, &id, "Design", "notes.md"),
        at(CHAT, &id, "Design", "moved.md"),
    );
    let refused = wait(fs.rename(&notes, &moved, &call(1)));
    assert_eq!(refused.unwrap_err().code, code::EXISTS);
    assert_eq!(std::fs::read(root.join("moved.md")).unwrap(), b"appeared");
    assert_eq!(std::fs::read(root.join("notes.md")).unwrap(), b"old");

    let appear = {
        let root = root.clone();
        move || std::fs::write(root.join("new.md"), b"appeared").unwrap()
    };
    let fs = b.another().at_each_step(once_at(Step::Written, appear));
    let new = at(CHAT, &id, "Design", "new.md");
    let refused = wait(fs.write(&new, "mine", false, None, &call(2)));
    assert_eq!(refused.unwrap_err().code, code::EXISTS);
    assert_eq!(std::fs::read(root.join("new.md")).unwrap(), b"appeared");
    // Nor is one in folders the move made on the way.
    let appear = {
        let root = root.clone();
        move || {
            std::fs::create_dir_all(root.join("a/b")).unwrap();
            std::fs::write(root.join("a/b/c.md"), b"appeared").unwrap();
        }
    };
    let fs = b.another().at_each_step(once_at(Step::Moving, appear));
    let deep = at(CHAT, &id, "Design", "a/b/c.md");
    assert_eq!(
        wait(fs.rename(&notes, &deep, &call(3))).unwrap_err().code,
        code::EXISTS
    );
    assert_eq!(std::fs::read(root.join("a/b/c.md")).unwrap(), b"appeared");
}

/// An undo of a new file removes the file it checked, and only that: a
/// file put at the name between the check and the removal stays.
#[test]
fn an_undo_removes_only_the_file_it_checked() {
    let (b, id) = design();
    let root = b.folder("Design");
    let swap = {
        let root = root.clone();
        move || {
            std::fs::remove_file(root.join("new.md")).unwrap();
            std::fs::write(root.join("new.md"), b"theirs").unwrap();
        }
    };
    let fs = b.another().at_each_step(once_at(Step::Removing, swap));
    let new = at(CHAT, &id, "Design", "new.md");
    wait(fs.write(&new, "mine", false, None, &call(1))).unwrap();
    let refused = wait(fs.undo(&AppId::from(CHAT), &call(1)));
    assert_eq!(refused.unwrap_err().code, code::UNDO_CONFLICT);
    assert_eq!(std::fs::read(root.join("new.md")).unwrap(), b"theirs");
    let names: Vec<String> = b.snapshot("Design").into_iter().map(|e| e.0).collect();
    assert_eq!(names, ["new.md", "notes.md", "sub", "sub/inner.md"]);
    // Without a swap, the file it made goes.
    let fs = b.another();
    let other = at(CHAT, &id, "Design", "other.md");
    wait(fs.write(&other, "mine", false, None, &call(2))).unwrap();
    wait(fs.undo(&AppId::from(CHAT), &call(2))).unwrap();
    assert!(!root.join("other.md").exists());
}

/// Where the child stops, and what the file must be after.
const POINTS: [(&str, &[u8]); 4] = [
    ("kept", b"old"),
    ("half", b"old"),
    ("written", b"old"),
    ("placed", b"new content"),
];

const STOP_AT: &str = "ISONOMIC_FILES_STOP_AT";

fn point(name: &str) -> Step<'static> {
    match name {
        "kept" => Step::Kept,
        "half" => Step::Half,
        "written" => Step::Written,
        _ => Step::Placed,
    }
}

/// The engine stopped during a write, at each fixed point: the file is
/// the old one or the new one, never anything else.
#[test]
fn stopping_the_engine_during_a_write_leaves_the_old_file_or_the_new() {
    let exe = std::env::current_exe().unwrap();
    for (name, expected) in POINTS {
        let env = supervisor::ChildEnv::minimal().with(STOP_AT, name);
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "a_write_that_is_stopped",
                "--ignored",
                "--nocapture",
            ])
            .env_clear()
            .envs(env.vars())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let (mut base, mut stopping) = (None, false);
        for line in lines.by_ref() {
            let line = line.unwrap();
            if let Some(path) = line.strip_prefix("base ") {
                base = Some(PathBuf::from(path));
            }
            if line == "stopping" {
                stopping = true;
                break;
            }
        }
        let base = base.expect("the child said where its folders are");
        assert!(stopping, "the child reached {name}");
        child.kill().unwrap();
        child.wait().unwrap();
        let file = base.join("home/Design/notes.md");
        assert_eq!(std::fs::read(&file).unwrap(), expected, "stopped at {name}");
        std::fs::remove_dir_all(&base).unwrap();
    }
}

/// The child: a write that waits, at the fixed point it is told, to be
/// stopped. Run only by the test above.
#[test]
#[ignore]
fn a_write_that_is_stopped() {
    let Ok(name) = std::env::var(STOP_AT) else {
        return;
    };
    let (b, id) = design();
    println!("base {}", b.base().display());
    let stop = move || {
        let mut out = std::io::stdout();
        writeln!(out, "stopping").unwrap();
        out.flush().unwrap();
        // Wait to be stopped: the parent never writes.
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        std::process::abort();
    };
    let fs = b.another().at_each_step(once_at(point(&name), stop));
    let notes = at(CHAT, &id, "Design", "notes.md");
    let _ = wait(fs.write(&notes, "new content", false, None, &call(1)));
    // Not reached when stopped; the folders stay for the parent either way.
    std::mem::forget(b);
}

/// Another program appends to the file while a write copies it, kept or
/// too large to keep: the write is refused, the file keeps that append,
/// and no temporary file is left.
#[test]
fn an_append_by_another_program_during_a_write_is_never_lost() {
    for (keep, max) in [(false, 8), (true, 1 << 20)] {
        let (b, id) = design();
        let path = b.folder("Design").join("big.md");
        std::fs::write(&path, b"0123456789").unwrap();
        let theirs = {
            let path = path.clone();
            move || {
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .unwrap();
                file.write_all(b"theirs").unwrap();
            }
        };
        let fs = b
            .another()
            .with_pre_image_max(max)
            .at_each_step(once_at(Step::Half, theirs));
        let big = at(CHAT, &id, "Design", "big.md");
        let refused = wait(fs.write_with(&big, "mine", true, None, &call(1), keep));
        assert_eq!(refused.unwrap_err().code, code::NOT_FOUND, "keep: {keep}");
        assert_eq!(std::fs::read(&path).unwrap(), b"0123456789theirs");
        let names: Vec<String> = b.snapshot("Design").into_iter().map(|e| e.0).collect();
        assert!(
            names.iter().all(|n| !n.contains("isonomic-partial")),
            "{names:?}"
        );
        assert!(fs.changes(&AppId::from(CHAT)).is_empty());
    }
}
