// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An undo the person confirmed may overwrite (`undo_with(.., true)`):
//! what was changed outside the engine since goes to the Trash, never
//! away, the change is put back, and the undo is noted with what it
//! moved. A folder above a place that is now a file still refuses it,
//! changing nothing. Hermetic: temporary folders only.

mod files_bench;

use agents::EngineFiles;
use files_bench::{at, Bench, CHAT};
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

/// Design linked for Chat to change without asking.
fn design() -> (Bench, String) {
    let b = Bench::new();
    let id = b.link(CHAT, "Design", FolderAccess::ReadWrite);
    b.allow_changes(CHAT, &id, "Design");
    b.put("Design", "notes.md", b"one\ntwo\n");
    b.put("Design", "icons/home.svg", b"<svg/>");
    (b, id)
}

fn noted(fs: &EngineFiles) -> Vec<(ChangeId, Vec<String>)> {
    fs.overwritten(&AppId::from(CHAT))
}

/// A file edited outside after a write: the edit goes to the Trash, the
/// write is undone, and the undo is noted with it.
#[test]
fn an_overwrite_moves_an_outside_edit_to_the_trash() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.write(&notes, "mine", false, None, &call(1))).unwrap();
    b.put("Design", "notes.md", b"theirs");
    let refused = wait(fs.undo_with(&app, &call(1), false)).unwrap_err();
    assert_eq!(refused.code, code::UNDO_CONFLICT);
    wait(fs.undo_with(&app, &call(1), true)).unwrap();
    let path = b.folder("Design").join("notes.md");
    assert_eq!(std::fs::read(path).unwrap(), b"one\ntwo\n");
    let trashed = b.trash().join("files/notes.md");
    assert_eq!(std::fs::read(trashed).unwrap(), b"theirs");
    assert_eq!(noted(fs), [(call(1), vec!["notes.md".to_owned()])]);
}

/// A file added to a moved folder goes to the Trash and the folder goes
/// back; a file edited inside it goes back with it, edited, since a move
/// keeps no content.
#[test]
fn an_overwrite_of_a_move_trashes_what_was_added_inside() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let before = b.snapshot("Design");
    let art = at(CHAT, &id, "Design", "art");
    wait(fs.rename(&at(CHAT, &id, "Design", "icons"), &art, &call(1))).unwrap();
    b.put("Design", "art/extra/a.svg", b"<extra/>");
    wait(fs.undo_with(&app, &call(1), true)).unwrap();
    assert_eq!(b.snapshot("Design"), before);
    assert!(b.trash().join("files/extra/a.svg").is_file());
    assert_eq!(noted(fs), [(call(1), vec!["art/extra".to_owned()])]);
    // Edited in place: back as it is, and nothing went to the Trash.
    wait(fs.rename(&at(CHAT, &id, "Design", "icons"), &art, &call(2))).unwrap();
    std::fs::write(b.folder("Design").join("art/home.svg"), b"<edited/>").unwrap();
    wait(fs.undo_with(&app, &call(2), true)).unwrap();
    let home = b.folder("Design").join("icons/home.svg");
    assert_eq!(std::fs::read(home).unwrap(), b"<edited/>");
    assert_eq!(noted(fs).len(), 1);
}

/// Something put where a moved item was goes to the Trash, and the item
/// goes back there.
#[test]
fn an_overwrite_of_a_move_trashes_what_took_its_place() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.rename(&notes, &at(CHAT, &id, "Design", "old.md"), &call(1))).unwrap();
    b.put("Design", "notes.md", b"new notes");
    wait(fs.undo_with(&app, &call(1), true)).unwrap();
    let path = b.folder("Design").join("notes.md");
    assert_eq!(std::fs::read(path).unwrap(), b"one\ntwo\n");
    assert!(!b.folder("Design").join("old.md").exists());
    let trashed = b.trash().join("files/notes.md");
    assert_eq!(std::fs::read(trashed).unwrap(), b"new notes");
}

/// A written file whose folder was removed outside: the folder is made
/// again and the file put back. Only a folder came back, so nothing is
/// noted.
#[test]
fn an_overwrite_makes_a_removed_folder_again() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    b.put("Design", "e/f/b.md", b"b");
    let before = b.snapshot("Design");
    let place = at(CHAT, &id, "Design", "e/f/b.md");
    wait(fs.write(&place, "new", false, None, &call(1))).unwrap();
    std::fs::remove_dir_all(b.folder("Design").join("e")).unwrap();
    wait(fs.undo_with(&app, &call(1), true)).unwrap();
    assert_eq!(b.snapshot("Design"), before);
    assert!(noted(fs).is_empty());
}

/// A folder above a place made a file outside: nothing can go inside a
/// file, so even an overwrite is refused, and nothing changes; neither
/// end of a move is touched.
#[test]
fn an_overwrite_is_refused_when_a_folder_above_is_a_file() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    b.put("Design", "d/a.md", b"a");
    wait(fs.trash(&at(CHAT, &id, "Design", "d/a.md"), &call(1))).unwrap();
    let d = b.folder("Design").join("d");
    std::fs::remove_dir(&d).unwrap();
    std::fs::write(&d, b"a file now").unwrap();
    let before = b.snapshot("Design");
    let refused = wait(fs.undo_with(&app, &call(1), true)).unwrap_err();
    assert_eq!(refused.code, code::UNDO_CONFLICT);
    assert!(
        refused.message.contains("no longer a folder"),
        "{}",
        refused.message
    );
    assert_eq!(b.snapshot("Design"), before);
    // A file moved out of `e`, written to where it went, and a file put
    // at `e`: the other end is untouched, nothing goes to the Trash.
    b.put("Design", "e/x.md", b"x");
    let y = at(CHAT, &id, "Design", "y.md");
    wait(fs.rename(&at(CHAT, &id, "Design", "e/x.md"), &y, &call(2))).unwrap();
    b.put("Design", "y.md", b"written since");
    let e = b.folder("Design").join("e");
    std::fs::remove_dir(&e).unwrap();
    std::fs::write(&e, b"a file now").unwrap();
    let before = b.snapshot("Design");
    let refused = wait(fs.undo_with(&app, &call(2), true)).unwrap_err();
    assert_eq!(refused.code, code::UNDO_CONFLICT);
    assert_eq!(b.snapshot("Design"), before);
    assert!(!b.trash().join("files").join("y.md").exists());
    assert!(noted(fs).is_empty());
}

/// A later change through the engine still comes first, overwrite or not.
#[test]
fn an_overwrite_still_waits_for_a_later_change() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.write(&notes, "a", false, None, &call(1))).unwrap();
    wait(fs.write(&notes, "b", false, None, &call(2))).unwrap();
    b.put("Design", "notes.md", b"outside");
    let refused = wait(fs.undo_with(&app, &call(1), true)).unwrap_err();
    assert_eq!(refused.code, code::CHANGED_SINCE);
    let path = b.folder("Design").join("notes.md");
    assert_eq!(std::fs::read(path).unwrap(), b"outside");
}

/// A file the engine made, under folders removed outside since: gone
/// with them, so the overwrite has nothing to remove and undoes. A folder
/// above made a file still refuses, changing nothing.
#[test]
fn an_overwrite_of_a_made_file_whose_folder_was_removed_undoes() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let before = b.snapshot("Design");
    let a = at(CHAT, &id, "Design", "new/sub/a.md");
    wait(fs.write(&a, "a", false, None, &call(1))).unwrap();
    std::fs::remove_dir_all(b.folder("Design").join("new")).unwrap();
    let refused = wait(fs.undo_with(&app, &call(1), false)).unwrap_err();
    assert_eq!(refused.code, code::UNDO_CONFLICT);
    wait(fs.undo_with(&app, &call(1), true)).unwrap();
    assert_eq!(b.snapshot("Design"), before);
    assert!(noted(fs).is_empty());
    // The folder above a file now.
    let c = at(CHAT, &id, "Design", "made/sub/c.md");
    wait(fs.write(&c, "c", false, None, &call(2))).unwrap();
    std::fs::remove_dir_all(b.folder("Design").join("made")).unwrap();
    std::fs::write(b.folder("Design").join("made"), b"a file now").unwrap();
    let before = b.snapshot("Design");
    let refused = wait(fs.undo_with(&app, &call(2), true)).unwrap_err();
    assert_eq!(refused.code, code::UNDO_CONFLICT);
    assert_eq!(b.snapshot("Design"), before);
}

/// Putting back fails after what was in the way went to the Trash (the
/// moved item is moved away again outside, at that moment): it comes
/// back from the Trash where it was, and nothing is noted.
#[test]
fn an_overwrite_that_cannot_put_back_takes_back_what_it_trashed() {
    use agents::files::Step;
    use std::sync::Mutex;
    let (b, id) = design();
    let app = AppId::from(CHAT);
    let old = b.folder("Design").join("old.md");
    let gone = b.folder("Design").join("gone.md");
    let then = Mutex::new(Some(move || std::fs::rename(old, gone).unwrap()));
    let fs = b.files.clone().at_each_step(move |now| {
        if now == Step::Cleared {
            if let Some(then) = then.lock().unwrap().take() {
                then();
            }
        }
    });
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.rename(&notes, &at(CHAT, &id, "Design", "old.md"), &call(1))).unwrap();
    b.put("Design", "notes.md", b"new notes");
    let refused = wait(fs.undo_with(&app, &call(1), true)).unwrap_err();
    assert_eq!(refused.code, code::UNDO_CONFLICT);
    let path = b.folder("Design").join("notes.md");
    assert_eq!(std::fs::read(path).unwrap(), b"new notes");
    assert!(!b.trash().join("files/notes.md").exists());
    assert!(!b.trash().join("info/notes.md.trashinfo").exists());
    assert!(noted(&fs).is_empty());
}

/// A purged session's overwriting undos are no longer noted.
#[test]
fn a_purged_sessions_overwrites_are_forgotten() {
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.write(&notes, "mine", false, None, &call(1))).unwrap();
    b.put("Design", "notes.md", b"theirs");
    wait(fs.undo_with(&app, &call(1), true)).unwrap();
    assert_eq!(noted(fs).len(), 1);
    wait(fs.forget(&[SessionId::from("s2")])).unwrap();
    assert_eq!(noted(fs).len(), 1);
    wait(fs.forget(&[SessionId::from("s1")])).unwrap();
    assert!(noted(fs).is_empty());
}
