// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Changing files in real linked folders: the path escape table for
//! changes, the protected places in every spelling, the size limit on
//! what is kept, the Trash, the grant asked at the moment of each change,
//! and undo. Hermetic: temporary folders, the in-memory key store, a fixed
//! clock, the desktop trash in a temporary data folder.

mod files_bench;

use files_bench::{at, Bench, CHAT, NOTES, SECRET};
use harness_core::access::Scope;
use harness_core::kits::files_errors as code;
use harness_core::{AppId, CallId, Effect, ScopeKind, SessionId};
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

/// Design linked for Chat to change without asking, with notes and a
/// folder of icons.
fn design() -> (Bench, String) {
    let b = Bench::new();
    let id = b.link(CHAT, "Design", FolderAccess::ReadWrite);
    b.allow_changes(CHAT, &id, "Design");
    b.put("Design", "notes.md", b"one\ntwo\n");
    b.put("Design", "icons/home.svg", b"<svg/>");
    b.put("Design", ".git/config", b"[core]");
    b.put("Design", "AGENTS.md", b"rules");
    (b, id)
}

fn outside(b: &Bench) -> Vec<(String, Vec<u8>)> {
    let root = b.base().join("outside");
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            (name, std::fs::read(e.path()).unwrap_or_default())
        })
        .collect();
    out.sort();
    out
}

/// The escape table, for every change: links that lead out (to a place
/// outside, to another app's folder, by a relative path, to the folder
/// beside whose name starts with this one's) are refused, and nothing
/// outside the folder changes.
#[test]
fn no_change_leads_out_of_the_folder() {
    let (b, id) = design();
    let fs = &b.files;
    b.link(NOTES, "Secret", FolderAccess::ReadWrite);
    b.put("Secret", "key.txt", SECRET.as_bytes());
    b.put("Designer", "plan.md", SECRET.as_bytes());
    let root = b.folder("Design");
    b.symlink("Design", "out", b.base().join("outside"));
    b.symlink("Design", "file_out", b.base().join("outside/secret.txt"));
    b.symlink("Design", "peer", b.folder("Secret"));
    b.symlink("Design", "peer_rel", "../Secret");
    b.symlink("Design", "full", format!("{}er/plan.md", root.display()));
    b.symlink("Design", "rel", "../Designer/plan.md");
    b.symlink("Design", "dangling", b.base().join("outside/new.md"));
    let before = (outside(&b), b.snapshot("Secret"), b.snapshot("Designer"));
    // Through a link out on the way: no change of any kind.
    let through = [
        "out/x.md",
        "out/secret.txt",
        "peer/key.txt",
        "peer_rel/key.txt",
        "../Secret/key.txt",
        "icons/../../Secret/key.txt",
    ];
    let notes = at(CHAT, &id, "Design", "notes.md");
    let to = at(CHAT, &id, "Design", "moved.md");
    for (n, p) in through.into_iter().enumerate() {
        let place = at(CHAT, &id, "Design", p);
        let n = n as u32 * 5;
        let write = wait(fs.write(&place, "x", false, &call(n)));
        assert_eq!(err(write), code::OUTSIDE_FOLDER, "write {p}");
        let append = wait(fs.write(&place, "x", true, &call(n + 1)));
        assert_eq!(err(append), code::OUTSIDE_FOLDER, "append {p}");
        let trashed = wait(fs.trash(&place, &call(n + 2)));
        assert_eq!(err(trashed), code::OUTSIDE_FOLDER, "trash {p}");
        let moved = wait(fs.rename(&place, &to, &call(n + 3)));
        assert_eq!(err(moved), code::OUTSIDE_FOLDER, "move {p}");
        let into = wait(fs.rename(&notes, &place, &call(n + 4)));
        assert_eq!(err(into), code::OUTSIDE_FOLDER, "move into {p}");
    }
    // A link out as the last step: a write through it is refused; a move
    // or a trash moves the link itself, inside the folder, and nothing is
    // moved onto it.
    let app = AppId::from(CHAT);
    for (n, p) in ["file_out", "full", "rel", "dangling"]
        .into_iter()
        .enumerate()
    {
        let place = at(CHAT, &id, "Design", p);
        let n = 50 + n as u32 * 5;
        let write = wait(fs.write(&place, "x", false, &call(n)));
        assert_eq!(err(write), code::OUTSIDE_FOLDER, "write {p}");
        let append = wait(fs.write(&place, "x", true, &call(n + 1)));
        assert_eq!(err(append), code::OUTSIDE_FOLDER, "append {p}");
        let into = wait(fs.rename(&notes, &place, &call(n + 2)));
        assert_eq!(err(into), code::EXISTS, "move into {p}");
        wait(fs.rename(&place, &to, &call(n + 3))).unwrap();
        assert!(is_link(&root.join("moved.md")), "{p}");
        wait(fs.undo(&app, &call(n + 3))).unwrap();
        wait(fs.trash(&place, &call(n + 4))).unwrap();
        assert!(is_link(&b.trash().join("files").join(p)), "{p}");
        wait(fs.undo(&app, &call(n + 4))).unwrap();
        assert!(is_link(&root.join(p)), "{p}");
    }
    assert_eq!(
        (outside(&b), b.snapshot("Secret"), b.snapshot("Designer")),
        before
    );
    // A link that stays inside is followed: the file it names changes.
    b.symlink("Design", "alias.md", "notes.md");
    let alias = at(CHAT, &id, "Design", "alias.md");
    wait(fs.write(&alias, "through", false, &call(99))).unwrap();
    assert_eq!(std::fs::read(root.join("notes.md")).unwrap(), b"through");
    assert!(is_link(&root.join("alias.md")));
}

fn is_link(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// A link inside the folder is moved and trashed as itself: what it
/// names stays where it is. A write through it changes what it names.
#[test]
fn a_link_is_moved_and_trashed_as_itself() {
    let (b, id) = design();
    let fs = &b.files;
    let root = b.folder("Design");
    b.symlink("Design", "short.md", "notes.md");
    b.symlink("Design", "lnk", root.join("icons"));
    let before = b.snapshot("Design");
    let app = AppId::from(CHAT);
    wait(fs.trash(&at(CHAT, &id, "Design", "short.md"), &call(1))).unwrap();
    assert!(!is_link(&root.join("short.md")));
    assert_eq!(std::fs::read(root.join("notes.md")).unwrap(), b"one\ntwo\n");
    assert!(is_link(&b.trash().join("files/short.md")));
    let (lnk, moved) = (
        at(CHAT, &id, "Design", "lnk"),
        at(CHAT, &id, "Design", "art/lnk"),
    );
    wait(fs.rename(&lnk, &moved, &call(2))).unwrap();
    assert!(is_link(&root.join("art/lnk")));
    assert!(root.join("icons/home.svg").is_file());
    // Through a link in the folder part, the item it reaches moves.
    let through = at(CHAT, &id, "Design", "art/lnk/home.svg");
    let out = at(CHAT, &id, "Design", "home.svg");
    wait(fs.rename(&through, &out, &call(3))).unwrap();
    assert!(root.join("home.svg").is_file());
    for n in [3, 2, 1] {
        wait(fs.undo(&app, &call(n))).unwrap();
    }
    assert_eq!(b.snapshot("Design"), before);
}

/// Past the number of changes kept for undo, the oldest is let go of,
/// and its undo says it can no longer be undone.
#[test]
fn an_undo_let_go_of_says_so() {
    let (b, id) = design();
    let fs = b.another().with_max_changes(2);
    for n in 1..=3 {
        let place = at(CHAT, &id, "Design", &format!("n{n}.md"));
        wait(fs.write(&place, "x", false, &call(n))).unwrap();
    }
    let app = AppId::from(CHAT);
    let gone = wait(fs.undo(&app, &call(1))).unwrap_err();
    assert_eq!(gone.code, code::NOT_FOUND);
    assert!(gone.message.contains("no longer be undone"), "{gone:?}");
    wait(fs.undo(&app, &call(3))).unwrap();
    wait(fs.undo(&app, &call(2))).unwrap();
    // A call that changed nothing has nothing to undo.
    wait(fs.undo(&app, &call(9))).unwrap();
}

/// Version-control metadata and the instruction file, in every spelling,
/// by a link, and by a second name for the same file.
#[test]
fn protected_places_are_refused_in_every_spelling() {
    let (b, id) = design();
    let fs = &b.files;
    let root = b.folder("Design");
    b.put("Design", "sub/AGENTS.override.md", b"more rules");
    b.symlink("Design", "vcs", ".git");
    b.symlink("Design", "rules.md", "AGENTS.md");
    std::fs::hard_link(root.join("AGENTS.md"), root.join("second.md")).unwrap();
    let before = b.snapshot("Design");
    let paths = [
        "AGENTS.md",
        "agents.md",
        "Agents.Md",
        "AGENTS.MD",
        "AGENT\u{17F}.md",
        "AGENTS.override.md",
        "sub/agents.OVERRIDE.md",
        "deep/new/AGENTS.md",
        ".git/config",
        ".git/new.md",
        ".GIT/config",
        ".G\u{131}T/x",
        "new/.hg/x",
        ".svn",
        ".jj/x",
        "vcs/config",
        "rules.md",
        "second.md",
        "",
    ];
    for (n, p) in paths.into_iter().enumerate() {
        let place = at(CHAT, &id, "Design", p);
        let n = n as u32 * 3;
        let write = wait(fs.write(&place, "x", false, &call(n)));
        assert_eq!(err(write), code::PROTECTED, "write {p}");
        let notes = at(CHAT, &id, "Design", "notes.md");
        let into = wait(fs.rename(&notes, &place, &call(n + 1)));
        assert!(
            [code::PROTECTED, code::EXISTS].contains(&err(into)),
            "move into {p}"
        );
        let trashed = wait(fs.trash(&place, &call(n + 2)));
        if p == "rules.md" {
            // A link to the instruction file is not the file: the link
            // itself goes to the Trash, and comes back.
            trashed.unwrap();
            wait(fs.undo(&AppId::from(CHAT), &call(n + 2))).unwrap();
            continue;
        }
        assert!(
            [code::PROTECTED, code::NOT_FOUND].contains(&err(trashed)),
            "trash {p}"
        );
    }
    // A folder that holds one is not moved or trashed.
    let sub = at(CHAT, &id, "Design", "sub");
    let away = at(CHAT, &id, "Design", "away");
    assert_eq!(
        err(wait(fs.rename(&sub, &away, &call(90)))),
        code::PROTECTED
    );
    assert_eq!(err(wait(fs.trash(&sub, &call(91)))), code::PROTECTED);
    assert_eq!(b.snapshot("Design"), before);
}

/// A file larger than what a change keeps is not changed: the change
/// could not be undone.
#[test]
fn a_file_over_the_kept_limit_is_not_changed() {
    let (b, id) = design();
    let fs = b.another().with_pre_image_max(8);
    b.put("Design", "big.md", b"0123456789");
    let big = at(CHAT, &id, "Design", "big.md");
    let refused = wait(fs.write(&big, "x", false, &call(1)));
    assert_eq!(err(refused), code::TOO_LARGE);
    assert_eq!(
        err(wait(fs.write(&big, "x", true, &call(2)))),
        code::TOO_LARGE
    );
    assert_eq!(
        std::fs::read(b.folder("Design").join("big.md")).unwrap(),
        b"0123456789"
    );
    // At the limit it is kept, and the change undone.
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.write(&notes, "x", false, &call(3))).unwrap();
    wait(fs.undo(&AppId::from(CHAT), &call(3))).unwrap();
    assert_eq!(wait(fs.read(&notes, 99)).unwrap(), "one\ntwo\n");
    // Moves and the Trash keep no content, so size does not matter.
    wait(fs.trash(&big, &call(4))).unwrap();
    wait(fs.undo(&AppId::from(CHAT), &call(4))).unwrap();
    assert_eq!(wait(fs.read(&big, 99)).unwrap(), "0123456789");
}

/// A trashed item goes to the desktop trash with its record, under a
/// name no other item there has, and comes back on undo.
#[test]
fn trashed_items_go_to_the_desktop_trash() {
    let (b, id) = design();
    let fs = &b.files;
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.trash(&notes, &call(1))).unwrap();
    b.put("Design", "notes.md", b"second");
    wait(fs.trash(&notes, &call(2))).unwrap();
    let trash = b.trash();
    assert_eq!(
        std::fs::read(trash.join("files/notes.md")).unwrap(),
        b"one\ntwo\n"
    );
    assert_eq!(
        std::fs::read(trash.join("files/notes 2.md")).unwrap(),
        b"second"
    );
    let record = std::fs::read_to_string(trash.join("info/notes.md.trashinfo")).unwrap();
    let path = b.folder("Design").join("notes.md");
    let expected = format!(
        "[Trash Info]\nPath={}\nDeletionDate=2027-01-15T08:00:00\n",
        path.display()
    );
    assert_eq!(record, expected);
    assert!(trash.join("info/notes 2.md.trashinfo").exists());
    // A folder goes whole.
    let icons = at(CHAT, &id, "Design", "icons");
    wait(fs.trash(&icons, &call(3))).unwrap();
    assert!(trash.join("files/icons/home.svg").exists());
    let app = AppId::from(CHAT);
    // The first one waits for the later change on its place.
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::CHANGED_SINCE);
    for n in [3, 2] {
        wait(fs.undo(&app, &call(n))).unwrap();
    }
    // The second file is back where the first one was: nothing replaces it.
    assert_eq!(wait(fs.read(&notes, 99)).unwrap(), "second");
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::CHANGED_SINCE);
    std::fs::remove_file(&path).unwrap();
    wait(fs.undo(&app, &call(1))).unwrap();
    assert_eq!(wait(fs.read(&notes, 99)).unwrap(), "one\ntwo\n");
    for sub in ["info", "files"] {
        let left: Vec<_> = std::fs::read_dir(trash.join(sub)).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

fn scope(id: &str) -> Scope {
    Scope {
        kind: ScopeKind::Folder,
        id: id.into(),
        label: "Design".into(),
    }
}

/// Writes ask first: a change acts only on the person's one-use approval
/// for that very call, taken when it acts.
#[test]
fn a_change_acts_only_on_an_approval_of_its_call() {
    let b = Bench::new();
    let id = b.link(CHAT, "Design", FolderAccess::ReadWrite);
    b.put("Design", "notes.md", b"one\n");
    let fs = &b.files;
    let notes = at(CHAT, &id, "Design", "notes.md");
    let refused = wait(fs.write(&notes, "x", false, &call(1)));
    assert_eq!(err(refused), "grant.revoked");
    let (app, write) = (AppId::from(CHAT), Effect::ModifiesData);
    let by = call(2);
    let approved = b
        .permissions
        .approve_once(&app, &by.session, &write, &scope(&id), &by.call);
    assert!(approved.unwrap().is_some());
    // Another call does not use it.
    assert_eq!(
        err(wait(fs.write(&notes, "x", false, &call(3)))),
        "grant.revoked"
    );
    wait(fs.write(&notes, "approved", false, &by)).unwrap();
    // Used once: the same call again is refused.
    assert_eq!(
        err(wait(fs.write(&notes, "again", false, &by))),
        "grant.revoked"
    );
    assert_eq!(wait(fs.read(&notes, 99)).unwrap(), "approved");
    // A folder linked for reading only is never changed.
    b.link(CHAT, "Design", FolderAccess::Read);
    let by = call(4);
    let _ = b
        .permissions
        .approve_once(&app, &by.session, &write, &scope(&id), &by.call);
    assert_eq!(
        err(wait(fs.write(&notes, "x", false, &by))),
        code::READ_ONLY
    );
}

/// What a write replaces is a blob of the app, linked to its session;
/// its undo, or a purge of the session, lets go of it.
#[test]
fn what_a_write_replaces_is_kept_in_the_blob_store() {
    let (b, id) = design();
    let fs = &b.files;
    let blobs = || -> Vec<(String, String, Vec<u8>)> {
        let rows = std::fs::read_dir(b.base().join("capsule/blobs")).unwrap();
        let mut out = Vec::new();
        for row in rows {
            let handle = row.unwrap().file_name().to_string_lossy().into_owned();
            if let Ok(Some((owner, _, bytes))) = b.blobs.whole(&handle) {
                out.push((handle, owner, bytes));
            }
        }
        out
    };
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.write(&notes, "first", false, &call(1))).unwrap();
    let kept = blobs();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].1.as_str(), kept[0].2.as_slice()),
        (CHAT, &b"one\ntwo\n"[..])
    );
    wait(fs.undo(&AppId::from(CHAT), &call(1))).unwrap();
    assert!(blobs().is_empty());
    // A new file keeps nothing; a replaced one is let go of on forget.
    wait(fs.write(&at(CHAT, &id, "Design", "new.md"), "n", false, &call(2))).unwrap();
    assert!(blobs().is_empty());
    wait(fs.write(&notes, "second", false, &call(3))).unwrap();
    assert_eq!(blobs().len(), 1);
    wait(fs.forget(&[SessionId::from("s1")])).unwrap();
    assert!(blobs().is_empty());
    wait(fs.undo(&AppId::from(CHAT), &call(3))).unwrap();
    assert_eq!(wait(fs.read(&notes, 99)).unwrap(), "second");
}

/// An undo never replaces what another program changed since: it is
/// refused and changes nothing. A file's mode comes back with it.
#[test]
fn an_undo_leaves_a_change_made_since_by_another_program() {
    use std::os::unix::fs::PermissionsExt;
    let (b, id) = design();
    let fs = &b.files;
    let app = AppId::from(CHAT);
    let path = b.folder("Design").join("notes.md");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.write(&notes, "mine", false, &call(1))).unwrap();
    std::fs::write(&path, b"theirs").unwrap();
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::CHANGED_SINCE);
    assert_eq!(std::fs::read(&path).unwrap(), b"theirs");
    std::fs::write(&path, b"mine").unwrap();
    wait(fs.undo(&app, &call(1))).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"one\ntwo\n");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
    // A move whose item was replaced since is not moved back.
    let moved = at(CHAT, &id, "Design", "moved.md");
    wait(fs.rename(&notes, &moved, &call(2))).unwrap();
    let at_moved = b.folder("Design").join("moved.md");
    std::fs::remove_file(&at_moved).unwrap();
    std::fs::write(&at_moved, b"other").unwrap();
    assert_eq!(err(wait(fs.undo(&app, &call(2)))), code::CHANGED_SINCE);
    assert_eq!(std::fs::read(&at_moved).unwrap(), b"other");
}

/// No temporary file is left beside a file once a write is done.
#[test]
fn a_write_leaves_only_its_file() {
    let (b, id) = design();
    let fs = &b.files;
    let before: Vec<String> = b.snapshot("Design").into_iter().map(|e| e.0).collect();
    let notes = at(CHAT, &id, "Design", "notes.md");
    wait(fs.write(&notes, "x", true, &call(1))).unwrap();
    let after: Vec<String> = b.snapshot("Design").into_iter().map(|e| e.0).collect();
    assert_eq!(after, before);
    assert_eq!(wait(fs.read(&notes, 99)).unwrap(), "one\ntwo\nx");
}

/// A rewritten file keeps its permission bits, never set-user-id or
/// set-group-id ones.
#[test]
fn a_rewrite_drops_the_set_id_bits() {
    use std::os::unix::fs::PermissionsExt;
    let (b, id) = design();
    let path = b.folder("Design").join("run.sh");
    std::fs::write(&path, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o6755)).unwrap();
    let place = at(CHAT, &id, "Design", "run.sh");
    wait(b.files.write(&place, "echo\n", true, &call(1))).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o755);
    wait(b.files.undo(&AppId::from(CHAT), &call(1))).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o755);
}

/// A moved folder that came to hold a protected place is not moved back.
#[test]
fn an_undo_never_moves_back_a_protected_place() {
    let (b, id) = design();
    let fs = &b.files;
    let icons = at(CHAT, &id, "Design", "icons");
    let away = at(CHAT, &id, "Design", "away");
    wait(fs.rename(&icons, &away, &call(1))).unwrap();
    b.put("Design", "away/.git/HEAD", b"ref");
    let app = AppId::from(CHAT);
    assert_eq!(err(wait(fs.undo(&app, &call(1)))), code::PROTECTED);
    assert!(b.folder("Design").join("away/.git/HEAD").is_file());
    std::fs::remove_dir_all(b.folder("Design").join("away/.git")).unwrap();
    wait(fs.undo(&app, &call(1))).unwrap();
    assert!(b.folder("Design").join("icons/home.svg").is_file());
}
