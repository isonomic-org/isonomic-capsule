// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A change to a file over what is kept for an undo: asked as one that
//! cannot be undone, made with nothing kept, and its undo says it cannot
//! be undone. A file at the limit is kept as before, and moves keep
//! answering as before. A write over the limit that was not asked about
//! as such is refused. Hermetic: temporary folders, sparse large files
//! (an append to one copies about 16 MiB of zeros into its new file).

mod files_bench;

use std::sync::Arc;

use agents::files::PRE_IMAGE_MAX;
use files_bench::{at, Bench, CHAT};
use harness_core::access::{GrantAnswer, Scope};
use harness_core::future::BoxFuture;
use harness_core::kits::files_errors as code;
use harness_core::{AppId, CallId, Effect, ScopeKind, SessionId, Value};
use harness_toolkit::files::contract::wait;
use harness_toolkit::files::{files_kit, ChangeId, FileSystem, FsResult};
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

/// A file of `len` zero bytes in Design, written sparse.
fn sparse(b: &Bench, path: &str, len: u64) {
    let file = std::fs::File::create(b.folder("Design").join(path)).unwrap();
    file.set_len(len).unwrap();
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
    }
}

fn args<const N: usize>(pairs: [(&str, &str); N]) -> Value {
    Value::object(pairs.map(|(k, v)| (k, Value::from(v))))
}

fn tool(tools: &[Arc<dyn Tool>], name: &str) -> Arc<dyn Tool> {
    let found = tools.iter().find(|t| t.spec().name == name);
    Arc::clone(found.expect("the kit has the tool"))
}

/// `t` at `input` as call `n`: whether its approval said undoable, and
/// whether its result names a pre-image.
fn asked_and_kept(t: &Arc<dyn Tool>, input: &Value, n: u32) -> (bool, bool) {
    let access = poll(t.access(input, &cx(n)).expect("a change is checked"));
    let reversible = access.expect("allowed").reversible;
    let ToolOutput::Done(done) = poll(t.call(input, &cx(n))) else {
        panic!("a change is done at once")
    };
    assert!(done.error.is_none(), "{:?}", done.error);
    let kept = done.meta.expect("meta").get("pre_image").is_some();
    (reversible, kept)
}

/// The write tool over a file over the limit asks as a change that cannot
/// be undone and makes it; its undo answers that it cannot be undone. A
/// file just under the limit is kept and undone as before.
#[test]
fn a_change_to_a_file_over_the_limit_asks_as_one_that_cannot_be_undone() {
    let (b, _) = design();
    let fs: Arc<dyn FileSystem> = Arc::new(b.files.clone());
    let tools = files_kit(Arc::clone(&fs));
    let write = tool(&tools, "write_file");
    sparse(&b, "big.bin", PRE_IMAGE_MAX + 1);
    let append = Value::object([
        ("path", Value::from("Design/big.bin")),
        ("text", Value::from("x")),
        ("append", Value::from(true)),
    ]);
    assert_eq!(asked_and_kept(&write, &append, 1), (false, false));
    let big = b.folder("Design").join("big.bin");
    let bytes = std::fs::read(&big).unwrap();
    assert_eq!(bytes.len() as u64, PRE_IMAGE_MAX + 2);
    assert_eq!(bytes.last(), Some(&b'x'));
    let undo = wait(fs.undo(&AppId::from(CHAT), &call(1)));
    assert_eq!(err(undo), code::TOO_LARGE);
    assert_eq!(std::fs::metadata(&big).unwrap().len(), PRE_IMAGE_MAX + 2);
    // Just under the limit: kept, and undone.
    sparse(&b, "under.bin", PRE_IMAGE_MAX - 1);
    let under = args([("path", "Design/under.bin"), ("text", "small")]);
    assert_eq!(asked_and_kept(&write, &under, 2), (true, true));
    let under = b.folder("Design").join("under.bin");
    assert_eq!(std::fs::read(&under).unwrap(), b"small");
    wait(fs.undo(&AppId::from(CHAT), &call(2))).unwrap();
    assert_eq!(std::fs::metadata(&under).unwrap().len(), PRE_IMAGE_MAX - 1);
    // Elsewhere in the folder, as before.
    let notes = args([("path", "Design/notes.md"), ("text", "three\n")]);
    assert_eq!(asked_and_kept(&write, &notes, 3), (true, true));
}

/// At the service: a write over the limit, whole or appended, is made in
/// one step with nothing kept; its undo says it cannot be undone, and an
/// earlier change on the same file waits for it. Moves and the Trash keep
/// no content, so they are undone whatever the size.
#[test]
fn a_write_over_the_limit_is_made_and_cannot_be_undone() {
    let (b, id) = design();
    let fs = b.another().with_pre_image_max(8);
    let app = AppId::from(CHAT);
    b.put("Design", "big.md", b"0123");
    let big = at(CHAT, &id, "Design", "big.md");
    let path = b.folder("Design").join("big.md");
    // Kept while at the limit.
    wait(fs.write(&big, "4567", true, &call(1))).unwrap();
    wait(fs.write(&big, "89", true, &call(2))).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789");
    // Over it now: asked about as such, made, nothing kept.
    assert!(!fs.reversible_at(&big));
    wait(fs.write(&big, "x", true, &call(3))).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789x");
    assert!(!fs.reversible_at(&big));
    wait(fs.write(&big, "replaced", false, &call(4))).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"replaced");
    for n in [4, 3] {
        assert_eq!(err(wait(fs.undo(&app, &call(n)))), code::TOO_LARGE);
    }
    // The earlier change would put back what an unkept one replaced.
    let earlier = wait(fs.undo(&app, &call(2)));
    assert_eq!(err(earlier), code::CHANGED_SINCE);
    assert_eq!(std::fs::read(&path).unwrap(), b"replaced");
    // No temporary file is left beside it.
    let names: Vec<_> = b.snapshot("Design").into_iter().map(|(p, _)| p).collect();
    assert_eq!(names, ["big.md", "notes.md"]);
    // Moves and the Trash: undone as before.
    b.put("Design", "large.md", b"0123456789");
    let large = at(CHAT, &id, "Design", "large.md");
    assert!(!fs.reversible_at(&large));
    wait(fs.trash(&large, &call(5))).unwrap();
    wait(fs.undo(&app, &call(5))).unwrap();
    assert_eq!(wait(fs.read(&large, 99)).unwrap(), "0123456789");
    let moved = at(CHAT, &id, "Design", "moved.md");
    wait(fs.rename(&large, &moved, &call(6))).unwrap();
    wait(fs.undo(&app, &call(6))).unwrap();
    assert_eq!(wait(fs.read(&large, 99)).unwrap(), "0123456789");
}

/// A write over the limit when the ask said it could be undone is
/// refused and changes nothing: the file grew since it was asked about,
/// or its size was not looked at (the app may not read the folder now,
/// and the ask does not tell it the size). The ask's answer is used once.
#[test]
fn a_write_over_the_limit_asked_about_as_undoable_is_refused() {
    let (b, id) = design();
    let fs = b.another().with_pre_image_max(8);
    b.put("Design", "grows.md", b"0123");
    let grows = at(CHAT, &id, "Design", "grows.md");
    let path = b.folder("Design").join("grows.md");
    assert!(fs.reversible_at(&grows));
    std::fs::write(&path, b"0123456789").unwrap();
    let refused = wait(fs.write(&grows, "x", true, &call(1)));
    assert_eq!(err(refused), code::TOO_LARGE);
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789");
    // Asked about as it is now, then made; the next write asks again.
    assert!(!fs.reversible_at(&grows));
    wait(fs.write(&grows, "x", true, &call(2))).unwrap();
    let again = wait(fs.write(&grows, "y", true, &call(3)));
    assert_eq!(err(again), code::TOO_LARGE);
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789x");
    // The folder's grants now allow changes but no reads: the size is not
    // looked at.
    let scope = Scope {
        kind: ScopeKind::Folder,
        id: id.clone(),
        label: "Design".into(),
    };
    b.permissions.revoke_on(CHAT, &scope).unwrap();
    b.allow_changes(CHAT, &id, "Design");
    let read = Effect::ReadsPrivateData;
    let answer = b.permissions.standing(&AppId::from(CHAT), &read, &scope);
    assert_ne!(answer, GrantAnswer::Allow);
    assert!(fs.reversible_at(&grows), "the size is not told");
    let refused = wait(fs.write(&grows, "z", true, &call(4)));
    assert_eq!(err(refused), code::TOO_LARGE);
    assert_eq!(std::fs::read(&path).unwrap(), b"0123456789x");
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
    let mv = tool(&files_kit(Arc::clone(&fs)), "move_path");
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
