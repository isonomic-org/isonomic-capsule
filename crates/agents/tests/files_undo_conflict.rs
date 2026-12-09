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
    wait(fs.write(&at(CHAT, &id, "Design", "e/b.md"), "new", false, &call(2))).unwrap();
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
    wait(fs.write(&home, "<new/>", false, &call(2))).unwrap();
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
        wait(fs.write(&a, "a", false, &call(1))).unwrap();
        wait(fs.write(&q, "q", false, &call(2))).unwrap();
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
