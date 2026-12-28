// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A change to a file over what is kept for an undo: asked as one that
//! cannot be undone, and made with nothing kept; its undo answers that
//! it cannot be undone. Told it can be, it is refused and the file left
//! as it is. A file under the limit is kept and undone as before; moves
//! and the Trash keep no content and answer as before. Hermetic:
//! temporary folders.

mod files_bench;

use std::sync::Arc;

use agents::files::PRE_IMAGE_MAX;
use files_bench::{at, Bench, CHAT};
use harness_core::future::BoxFuture;
use harness_core::kits::files_errors as code;
use harness_core::{AppId, CallId, SessionId, Value};
use harness_toolkit::files::contract::wait;
use harness_toolkit::files::{ChangeId, FileSystem, FsResult};
use harness_toolkit::FilesKit;
use harness_tools::{Tool, ToolCtx, ToolOutput};
use isonomic_proto::permissions::FolderAccess;

fn err<T: std::fmt::Debug>(r: FsResult<T>) -> &'static str {
    r.expect_err("the service must refuse this").code
}

fn call(n: u32) -> ChangeId {
    ChangeId {
        session: SessionId::from("s1"),
        call: CallId::from(format!("cal_{n:04}").as_str()),
    }
}

/// Design linked for Chat to change without asking, with notes.
fn design() -> (Bench, String) {
    let b = Bench::new();
    let id = b.link(CHAT, "Design", FolderAccess::ReadWrite);
    b.allow_changes(CHAT, &id, "Design");
    b.put("Design", "notes.md", b"one\ntwo\n");
    (b, id)
}

/// A text file of `len` bytes of `a` in Design.
fn filled(b: &Bench, path: &str, len: u64) {
    use std::io::Write;
    let mut file = std::fs::File::create(b.folder("Design").join(path)).unwrap();
    let chunk = vec![b'a'; 1 << 20];
    let mut left = len;
    while left > 0 {
        let n = left.min(chunk.len() as u64);
        file.write_all(&chunk[..n as usize]).unwrap();
        left -= n;
    }
}

fn poll<T>(f: BoxFuture<'_, T>) -> T {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut f = f;
    match f.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => panic!("the service answers at once off a runtime"),
    }
}

fn cx(n: u32) -> ToolCtx {
    ToolCtx {
        session: SessionId::from("s1"),
        app: AppId::from(CHAT),
        call: CallId::from(format!("cal_{n:04}").as_str()),
        now: 0,
        child: None,
        result_cap: None,
        turn: None,
        asker: None,
    }
}

fn args<const N: usize>(pairs: [(&str, &str); N]) -> Value {
    Value::object(pairs.map(|(k, v)| (k, Value::from(v))))
}

fn tool(tools: &[Arc<dyn Tool>], name: &str) -> Arc<dyn Tool> {
    let found = tools.iter().find(|t| t.spec().name == name);
    Arc::clone(found.expect("the kit has the tool"))
}

/// The last `n` bytes of the file at `path`, read without loading it.
fn tail(path: &std::path::Path, n: u64) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).unwrap();
    file.seek(SeekFrom::End(-(n as i64))).unwrap();
    let mut out = Vec::new();
    file.read_to_end(&mut out).unwrap();
    out
}

/// The write tool refuses a file over its own read limit before asking,
/// so one over the undo limit never reaches the service through it. At
/// the service, told it cannot be undone, a change to a file over the
/// limit, appended or whole, is made with nothing kept; its undo answers
/// that it cannot be undone, and the listing says so. A file just under
/// the limit is kept and undone as before.
#[test]
fn a_change_to_a_file_over_the_limit_is_made_as_one_that_cannot_be_undone() {
    let (b, id) = design();
    let fs: Arc<dyn FileSystem> = Arc::new(b.files.clone());
    let write = tool(&FilesKit::new(Arc::clone(&fs)).tools(), "write_file");
    let app = AppId::from(CHAT);
    filled(&b, "big.txt", PRE_IMAGE_MAX + 1);
    let big = b.folder("Design").join("big.txt");
    let input = Value::object([
        ("path", Value::from("Design/big.txt")),
        ("text", Value::from("xy")),
        ("append", Value::from(true)),
    ]);
    match poll(write.access(&input, &cx(1)).expect("a change is checked")) {
        Err(done) => assert_eq!(done.error.expect("an error").code, code::TOO_LARGE),
        Ok(a) => panic!("allowed: {a:?}"),
    }
    assert_eq!(std::fs::metadata(&big).unwrap().len(), PRE_IMAGE_MAX + 1);

    let place = at(CHAT, &id, "Design", "big.txt");
    wait(
        b.files
            .write_with(&place, "xy", true, None, &call(1), false),
    )
    .unwrap();
    assert_eq!(std::fs::metadata(&big).unwrap().len(), PRE_IMAGE_MAX + 3);
    assert_eq!(tail(&big, 4), b"aaxy");
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::NOT_FOUND);
    assert_eq!(tail(&big, 2), b"xy");
    // Whole: written over it, nothing kept, nothing left beside it.
    wait(
        b.files
            .write_with(&place, "x", false, None, &call(2), false),
    )
    .unwrap();
    assert_eq!(std::fs::read(&big).unwrap(), b"x");
    assert_eq!(err(wait(fs.undo(&app, &call(2)))), code::NOT_FOUND);
    let names: Vec<_> = b.snapshot("Design").into_iter().map(|(p, _)| p).collect();
    assert_eq!(names, ["big.txt", "notes.md"]);
    let listed = b.files.changes(&app);
    let undoable: Vec<_> = listed.iter().map(|c| c.undoable).collect();
    assert_eq!(undoable, [false, false]);
    // Just under the limit: kept, and undone.
    filled(&b, "under.txt", PRE_IMAGE_MAX - 6);
    let under = at(CHAT, &id, "Design", "under.txt");
    wait(
        b.files
            .write_with(&under, "small", true, None, &call(3), true),
    )
    .unwrap();
    let under = b.folder("Design").join("under.txt");
    assert_eq!(tail(&under, 6), b"asmall");
    assert!(b.files.changes(&app)[2].undoable);
    wait(fs.undo(&app, &call(3))).unwrap();
    assert_eq!(std::fs::metadata(&under).unwrap().len(), PRE_IMAGE_MAX - 6);
}

/// A file that grew past the limit after its call was told the change can
/// be undone: refused, the file as it is.
#[test]
fn a_file_grown_past_the_limit_after_an_undoable_ask_is_refused() {
    let (b, _) = design();
    let fs: Arc<dyn FileSystem> = Arc::new(b.files.clone());
    let write = tool(&FilesKit::new(Arc::clone(&fs)).tools(), "write_file");
    let input = Value::object([
        ("path", Value::from("Design/notes.md")),
        ("text", Value::from("x")),
        ("append", Value::from(true)),
    ]);
    let access = poll(write.access(&input, &cx(1)).expect("a change is checked"));
    assert!(access.expect("allowed").reversible);
    filled(&b, "notes.md", PRE_IMAGE_MAX + 1);
    let ToolOutput::Done(done) = poll(write.call(&input, &cx(1))) else {
        panic!("a change is done at once")
    };
    assert_eq!(done.error.expect("refused").code, code::TOO_LARGE);
    let notes = b.folder("Design").join("notes.md");
    assert_eq!(std::fs::metadata(&notes).unwrap().len(), PRE_IMAGE_MAX + 1);
    assert_eq!(tail(&notes, 1), b"a");
    assert!(b.files.changes(&AppId::from(CHAT)).is_empty());
}

/// At the service, told the change cannot be undone: a file over the
/// limit is appended to, its mode kept, and an earlier change on the same
/// place can no longer be undone either. One within the limit is still
/// kept. Moves and the Trash are made and undone whatever they are told.
#[test]
fn a_change_told_it_cannot_be_undone_keeps_nothing_over_the_limit() {
    use std::os::unix::fs::PermissionsExt;
    let (b, id) = design();
    let fs = b.another().with_pre_image_max(8);
    let app = AppId::from(CHAT);
    let notes = at(CHAT, &id, "Design", "notes.md");
    let path = b.folder("Design").join("notes.md");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    // Within the limit: kept although told otherwise, and undoable.
    wait(fs.write_with(&notes, "0123456789", false, None, &call(1), false)).unwrap();
    assert!(fs.changes(&app)[0].undoable);
    // Now over it: nothing kept.
    wait(fs.write_with(&notes, "!", true, None, &call(2), false)).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789!");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
    assert_eq!(err(wait(fs.undo(&app, &call(2)))), code::NOT_FOUND);
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::NOT_FOUND);
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789!");
    let undoable: Vec<_> = fs.changes(&app).iter().map(|c| c.undoable).collect();
    assert_eq!(undoable, [false, false]);
    // Moves and the Trash: made and undone as before.
    wait(fs.trash_with(&notes, &call(3), false)).unwrap();
    wait(fs.undo(&app, &call(3))).unwrap();
    let moved = at(CHAT, &id, "Design", "moved.md");
    wait(fs.rename_with(&notes, &moved, &call(4), false)).unwrap();
    assert!(fs.changes(&app)[2].undoable);
    wait(fs.undo(&app, &call(4))).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789!");
    let names: Vec<_> = b.snapshot("Design").into_iter().map(|(p, _)| p).collect();
    assert_eq!(names, ["notes.md"]);
}

/// At the service: a write over the limit, whole or appended, is refused
/// and changes nothing; at the limit it is kept and undone. Moves and the
/// Trash keep no content, so they are made and undone whatever the size.
#[test]
fn a_write_over_the_limit_is_refused() {
    let (b, id) = design();
    let fs = b.another().with_pre_image_max(8);
    let app = AppId::from(CHAT);
    b.put("Design", "big.md", b"0123456789");
    let big = at(CHAT, &id, "Design", "big.md");
    let path = b.folder("Design").join("big.md");
    assert!(!fs.reversible_at(&big));
    assert_eq!(
        err(wait(fs.write(&big, "x", false, None, &call(1)))),
        code::TOO_LARGE
    );
    assert_eq!(
        err(wait(fs.write(&big, "x", true, None, &call(2)))),
        code::TOO_LARGE
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789");
    // At the limit it is kept, and the change undone.
    let notes = at(CHAT, &id, "Design", "notes.md");
    assert!(fs.reversible_at(&notes));
    wait(fs.write(&notes, "x", false, None, &call(3))).unwrap();
    wait(fs.undo(&app, &call(3))).unwrap();
    assert_eq!(wait(fs.read(&notes, 99)).unwrap(), "one\ntwo\n");
    // Moves and the Trash: made and undone as before.
    wait(fs.trash(&big, &call(4))).unwrap();
    wait(fs.undo(&app, &call(4))).unwrap();
    assert_eq!(wait(fs.read(&big, 99)).unwrap(), "0123456789");
    let moved = at(CHAT, &id, "Design", "moved.md");
    wait(fs.rename(&big, &moved, &call(5))).unwrap();
    wait(fs.undo(&app, &call(5))).unwrap();
    assert_eq!(wait(fs.read(&big, 99)).unwrap(), "0123456789");
    // No temporary file is left beside it.
    let names: Vec<_> = b.snapshot("Design").into_iter().map(|(p, _)| p).collect();
    assert_eq!(names, ["big.md", "notes.md"]);
}

/// A move counts its destination too; one whose destination folder is
/// linked for reading only, or another linked folder, or a folder the
/// disk will not write in, answers as before.
#[test]
fn a_move_to_a_read_only_destination_answers_as_before() {
    let (b, _) = design();
    b.link(CHAT, "Shelf", FolderAccess::Read);
    b.put("Shelf", "old.md", b"old");
    let fs: Arc<dyn FileSystem> = Arc::new(b.files.clone());
    let mv = tool(&FilesKit::new(Arc::clone(&fs)).tools(), "move_path");
    let refused = |input: &Value| match poll(mv.access(input, &cx(1)).unwrap()) {
        Err(done) => done.error.expect("an error").code,
        Ok(a) => panic!("allowed: {a:?}"),
    };
    let across = args([("from", "Design/notes.md"), ("to", "Shelf/notes.md")]);
    assert_eq!(refused(&across), code::CROSS_FOLDER);
    let inside = args([("from", "Shelf/old.md"), ("to", "Shelf/new.md")]);
    assert_eq!(refused(&inside), code::READ_ONLY);
    // A folder in Design the disk will not write in: asked as before,
    // undoable, and the move fails, changing nothing.
    let locked = b.folder("Design").join("locked");
    std::fs::create_dir(&locked).unwrap();
    let mode = |m| std::os::unix::fs::PermissionsExt::from_mode(m);
    std::fs::set_permissions(&locked, mode(0o555)).unwrap();
    let into = args([
        ("from", "Design/notes.md"),
        ("to", "Design/locked/notes.md"),
    ]);
    let access = poll(mv.access(&into, &cx(2)).unwrap()).expect("allowed");
    assert!(access.reversible);
    let ToolOutput::Done(done) = poll(mv.call(&into, &cx(2))) else {
        panic!("a move is done at once")
    };
    // An account the disk lets write anywhere moves it all the same.
    if std::fs::write(locked.join("probe"), b"").is_err() {
        assert_eq!(done.error.expect("refused").code, code::NOT_FOUND);
        assert!(b.folder("Design").join("notes.md").exists());
    }
    std::fs::set_permissions(&locked, mode(0o755)).unwrap();
}
