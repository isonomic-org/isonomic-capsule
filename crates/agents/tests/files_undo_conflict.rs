// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An undo whose places were changed some other way since is refused with
//! `files.undo_conflict` and changes nothing: a place that no longer
//! holds what the change left there, or a folder above one that is gone
//! or is no longer a folder. Put back as the change left it, it undoes.
//! Hermetic: temporary folders only.

mod files_bench;

use files_bench::{at, Bench, CHAT};
use harness_core::kits::files_errors as code;
use harness_core::{AppId, CallId, SessionId};
use harness_toolkit::files::contract::wait;
use harness_toolkit::files::{ChangeId, FileSystem, FsResult};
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

/// Design linked for Chat to change without asking.
fn design() -> (Bench, String) {
    let b = Bench::new();
    let id = b.link(CHAT, "Design", FolderAccess::ReadWrite);
    b.allow_changes(CHAT, &id, "Design");
    b.put("Design", "notes.md", b"one\ntwo\n");
    b.put("Design", "icons/home.svg", b"<svg/>");
    (b, id)
}

/// A folder above a trashed file became a file, or a folder above a
/// written file is gone: refused, nothing changed.
#[test]
fn an_undo_is_refused_when_a_folder_above_its_place_is_gone() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    b.put("Design", "d/a.md", b"a");
    wait(fs.trash(&at(CHAT, &id, "Design", "d/a.md"), &call(1))).unwrap();
    let d = b.folder("Design").join("d");
    std::fs::remove_dir(&d).unwrap();
    std::fs::write(&d, b"a file now").unwrap();
    let before = b.snapshot("Design");
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::UNDO_CONFLICT);
    assert_eq!(b.snapshot("Design"), before);
    // A written file whose folder was removed with it.
    b.put("Design", "e/b.md", b"b");
    wait(fs.write(
        &at(CHAT, &id, "Design", "e/b.md"),
        "new",
        false,
        None,
        &call(2),
    ))
    .unwrap();
    std::fs::remove_dir_all(b.folder("Design").join("e")).unwrap();
    let before = b.snapshot("Design");
    assert_eq!(err(wait(fs.undo(&app, &call(2)))), code::UNDO_CONFLICT);
    assert_eq!(b.snapshot("Design"), before);
}

/// A moved folder that came to hold another file is not moved back;
/// once the file is gone again, it is.
#[test]
fn an_undo_of_a_move_is_refused_when_the_folder_changed() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let icons = at(CHAT, &id, "Design", "icons");
    let art = at(CHAT, &id, "Design", "art");
    wait(fs.rename(&icons, &art, &call(1))).unwrap();
    b.put("Design", "art/extra.svg", b"<extra/>");
    let before = b.snapshot("Design");
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::UNDO_CONFLICT);
    assert_eq!(b.snapshot("Design"), before);
    // A file inside edited is a change too.
    std::fs::remove_file(b.folder("Design").join("art/extra.svg")).unwrap();
    std::fs::write(b.folder("Design").join("art/home.svg"), b"<other/>").unwrap();
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::UNDO_CONFLICT);
    // The engine's own change inside it, undone first, is no conflict.
    let (b, id) = design();
    let fs = &b.files;
    wait(fs.rename(&icons_of(&id), &at(CHAT, &id, "Design", "art"), &call(1))).unwrap();
    let home = at(CHAT, &id, "Design", "art/home.svg");
    wait(fs.write(&home, "<new/>", false, None, &call(2))).unwrap();
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::CHANGED_SINCE);
    wait(fs.undo(&app, &call(2))).unwrap();
    wait(fs.undo(&app, &call(1))).unwrap();
    let home = b.folder("Design").join("icons/home.svg");
    assert_eq!(std::fs::read(home).unwrap(), b"<svg/>");
}

fn icons_of(id: &str) -> harness_toolkit::files::Place {
    at(CHAT, id, "Design", "icons")
}

/// A folder the first change made, emptied by a later change that moved
/// or trashed what was in it, stays for that change's undo, either way.
#[test]
fn a_folder_a_change_made_stays_for_a_later_change_that_emptied_it() {
    for trash in [false, true] {
        let (b, id) = design();
        let fs = &b.files;
        let app = AppId::from(CHAT);
        let before = b.snapshot("Design");
        let a = at(CHAT, &id, "Design", "new/a.md");
        let q = at(CHAT, &id, "Design", "new/q.md");
        wait(fs.write(&a, "a", false, None, &call(1))).unwrap();
        wait(fs.write(&q, "q", false, None, &call(2))).unwrap();
        match trash {
            true => wait(fs.trash(&q, &call(3))).unwrap(),
            false => wait(fs.rename(&q, &at(CHAT, &id, "Design", "q.md"), &call(3))).unwrap(),
        }
        for n in [1, 3, 2] {
            wait(fs.undo(&app, &call(n))).unwrap();
        }
        assert_eq!(b.snapshot("Design"), before, "trash: {trash}");
    }
}

/// Another program adds a file to a moved folder, then the engine writes
/// and undoes its own change inside: the move's undo still sees the
/// other program's file, and is refused.
#[test]
fn an_outside_change_before_an_inner_change_still_counts() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    wait(fs.rename(&icons_of(&id), &at(CHAT, &id, "Design", "art"), &call(1))).unwrap();
    b.put("Design", "art/theirs.svg", b"<theirs/>");
    let home = at(CHAT, &id, "Design", "art/home.svg");
    wait(fs.write(&home, "<new/>", false, None, &call(2))).unwrap();
    wait(fs.undo(&app, &call(2))).unwrap();
    let before = b.snapshot("Design");
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::UNDO_CONFLICT);
    assert_eq!(b.snapshot("Design"), before);
    // The same after the engine's change: noted over by nothing.
    let (b, id) = design();
    let fs = &b.files;
    wait(fs.rename(&icons_of(&id), &at(CHAT, &id, "Design", "art"), &call(1))).unwrap();
    let home = at(CHAT, &id, "Design", "art/home.svg");
    wait(fs.write(&home, "<new/>", false, None, &call(2))).unwrap();
    b.put("Design", "art/theirs.svg", b"<theirs/>");
    std::fs::remove_file(b.folder("Design").join("art/theirs.svg")).unwrap();
    b.put("Design", "art/theirs2.svg", b"<theirs/>");
    wait(fs.undo(&app, &call(2))).unwrap();
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::UNDO_CONFLICT);
}

/// A moved folder that could not be read as the move left it: its undo
/// is refused rather than made unchecked.
#[test]
fn an_undo_of_a_move_of_a_folder_that_could_not_be_read_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let (b, id) = design();
    let fs = &b.files;
    let odd = std::ffi::OsStr::from_bytes(b"odd\xff");
    std::fs::create_dir(b.folder("Design").join("icons").join(odd)).unwrap();
    wait(fs.rename(&icons_of(&id), &at(CHAT, &id, "Design", "art"), &call(1))).unwrap();
    let app = AppId::from(CHAT);
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::UNDO_CONFLICT);
    assert!(b.folder("Design").join("art/home.svg").is_file());
}

/// An item the person has since taken out of the Trash, or emptied it of:
/// its undo says so.
#[test]
fn an_undo_of_a_trash_emptied_since_says_so() {
    let (b, id) = design();
    let fs = &b.files;
    wait(fs.trash(&at(CHAT, &id, "Design", "notes.md"), &call(1))).unwrap();
    std::fs::remove_file(b.trash().join("files/notes.md")).unwrap();
    let refused = wait(fs.undo(&AppId::from(CHAT), &call(1))).unwrap_err();
    assert_eq!(refused.code, code::NOT_FOUND);
    assert!(
        refused.message.contains("no longer in the Trash"),
        "{}",
        refused.message
    );
}

/// A folder kept for a later session's changes goes once that session is
/// purged.
#[test]
fn a_kept_folder_goes_when_the_changes_holding_it_are_forgotten() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let other = |n: u32| ChangeId {
        session: SessionId::from("s2"),
        call: CallId::from(format!("cal_{n:04}").as_str()),
    };
    let q = at(CHAT, &id, "Design", "new/q.md");
    wait(fs.write(
        &at(CHAT, &id, "Design", "new/a.md"),
        "a",
        false,
        None,
        &call(1),
    ))
    .unwrap();
    wait(fs.write(&q, "q", false, None, &other(2))).unwrap();
    wait(fs.trash(&q, &other(3))).unwrap();
    wait(fs.undo(&app, &call(1))).unwrap();
    assert!(b.folder("Design").join("new").is_dir());
    wait(fs.forget(&[SessionId::from("s2")])).unwrap();
    assert!(!b.folder("Design").join("new").exists());
}

/// A folder the engine moved, then a write inside that made a folder:
/// undone, the folder it made goes before the moved folder is noted
/// again, so the move's own undo goes through.
#[test]
fn a_folder_an_undo_made_goes_before_the_moved_folder_is_noted() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let before = b.snapshot("Design");
    wait(fs.rename(&icons_of(&id), &at(CHAT, &id, "Design", "art"), &call(1))).unwrap();
    let x = at(CHAT, &id, "Design", "art/new/x.md");
    wait(fs.write(&x, "x", false, None, &call(2))).unwrap();
    wait(fs.undo(&app, &call(2))).unwrap();
    wait(fs.undo(&app, &call(1))).unwrap();
    assert_eq!(b.snapshot("Design"), before);
}

/// A folder the engine moved again, itself or a folder above it, is
/// followed to where it is now: changes inside it are noted there.
#[test]
fn a_folder_the_engine_moved_again_is_followed() {
    for (first, (from, to), inner) in [
        ("art", ("art", "pics"), "pics/home.svg"),
        ("box/art", ("box", "crate"), "crate/art/home.svg"),
    ] {
        let (b, id) = design();
        let fs = &b.files;
        let app = AppId::from(CHAT);
        let before = b.snapshot("Design");
        let place = |p: &str| at(CHAT, &id, "Design", p);
        wait(fs.rename(&icons_of(&id), &place(first), &call(1))).unwrap();
        wait(fs.rename(&place(from), &place(to), &call(2))).unwrap();
        wait(fs.write(&place(inner), "<new/>", false, None, &call(3))).unwrap();
        for n in [3, 2, 1] {
            wait(fs.undo(&app, &call(n))).unwrap();
        }
        assert_eq!(b.snapshot("Design"), before, "{inner}");
    }
}

/// Followed or not, a change made outside a folder the engine moved again
/// is still caught: before the second move's undo, or after it.
#[test]
fn an_outside_change_in_a_folder_moved_again_still_counts() {
    for after_second in [false, true] {
        let (b, id) = design();
        let fs = &b.files;
        let app = AppId::from(CHAT);
        let place = |p: &str| at(CHAT, &id, "Design", p);
        wait(fs.rename(&icons_of(&id), &place("art"), &call(1))).unwrap();
        wait(fs.rename(&place("art"), &place("pics"), &call(2))).unwrap();
        wait(fs.write(&place("pics/home.svg"), "<new/>", false, None, &call(3))).unwrap();
        wait(fs.undo(&app, &call(3))).unwrap();
        if after_second {
            wait(fs.undo(&app, &call(2))).unwrap();
            b.put("Design", "art/theirs.svg", b"<theirs/>");
        } else {
            b.put("Design", "pics/theirs.svg", b"<theirs/>");
            assert_eq!(err(wait(fs.undo(&app, &call(2)))), code::UNDO_CONFLICT);
            continue;
        }
        let before = b.snapshot("Design");
        assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::UNDO_CONFLICT);
        assert_eq!(b.snapshot("Design"), before);
    }
}
