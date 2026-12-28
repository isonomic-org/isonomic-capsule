// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The file service over real linked folders, for reading: what the
//! harness's files contract (`files_contract.rs`) does not check, the
//! grant checked again at every call, and the files kit offered over it.
//! Hermetic: temporary folders, the identity library's in-memory key
//! store, a fixed clock.

mod files_bench;

use std::sync::Arc;

use files_bench::{at, search, Bench, CHAT, NOTES, SECRET};
use harness_core::access::Scope;
use harness_core::kits::files_errors as code;
use harness_core::{AppId, CallId, ScopeKind, SessionId};
use harness_toolkit::files::contract::wait;
use harness_toolkit::files::{ChangeId, FileSystem, FsResult};
use harness_toolkit::FilesKit;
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

/// Design and Archive linked for Chat, Secret for Notes, as the
/// contract's bench arranges them.
struct Arranged {
    b: Bench,
    design: String,
    archive: String,
    secret: String,
}

fn arranged() -> Arranged {
    let b = Bench::new();
    let design = b.link(CHAT, "Design", FolderAccess::ReadWrite);
    let archive = b.link(CHAT, "Archive", FolderAccess::Read);
    let secret = b.link(NOTES, "Secret", FolderAccess::ReadWrite);
    b.put("Design", "notes.md", b"one\ntwo\n");
    b.put("Design", "icons/home.svg", b"<svg/>");
    b.put("Design", ".git/config", b"[core]");
    b.put("Archive", "old.md", b"old\n");
    b.put("Secret", "key.txt", SECRET.as_bytes());
    Arranged {
        b,
        design,
        archive,
        secret,
    }
}

/// Beyond the contract: `stat` gains nothing in another app's folder,
/// and an unlinked folder is no longer listed.
#[test]
fn stat_and_the_list_of_links_follow_the_links() {
    let a = arranged();
    let fs = &a.b.files;
    let stolen = at(CHAT, &a.secret, "Secret", "key.txt");
    assert_eq!(err(wait(fs.stat(&stolen))), code::NOT_LINKED);
    a.b.unlink(CHAT, &a.design);
    let labels: Vec<String> = fs
        .linked(&AppId::from(CHAT))
        .into_iter()
        .map(|l| l.label)
        .collect();
    assert_eq!(labels, ["Archive"]);
}

/// The read grant is checked at the moment of the read: a grant revoked
/// while the folder is still listed is refused at once.
#[test]
fn a_revoked_folder_is_refused_at_once() {
    let a = arranged();
    let notes = at(CHAT, &a.design, "Design", "notes.md");
    assert!(wait(a.b.files.read(&notes, 99)).is_ok());
    let scope = Scope {
        kind: ScopeKind::Folder,
        id: a.design.clone(),
        label: "Design".into(),
    };
    a.b.permissions.revoke_on(CHAT, &scope).unwrap();
    assert!(a
        .b
        .files
        .linked(&AppId::from(CHAT))
        .iter()
        .any(|l| l.id == a.design));
    assert_eq!(err(wait(a.b.files.read(&notes, 99))), code::NOT_LINKED);
    let root = at(CHAT, &a.design, "Design", "");
    assert_eq!(err(wait(a.b.files.list(&root))), code::NOT_LINKED);
    let archive = at(CHAT, &a.archive, "Archive", "old.md");
    assert_eq!(wait(a.b.files.read(&archive, 99)).as_deref(), Ok("old\n"));
}

/// A revoke while a search runs stops it: the folder is checked again on
/// entering each folder, and the search answers nothing. The revoke comes
/// at a fixed check, the one on entering `one/two`.
#[test]
fn a_revoke_during_a_search_stops_it() {
    let a = arranged();
    for sub in ["one", "one/two"] {
        a.b.put("Design", &format!("{sub}/match.md"), b"x\n");
    }
    let permissions = a.b.permissions.clone();
    let scope = Scope {
        kind: ScopeKind::Folder,
        id: a.design.clone(),
        label: "Design".into(),
    };
    let checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&checks);
    // The call's own check, the root, `.git` is skipped, `icons`, `one`,
    // then `one/two`.
    let files = agents::EngineFiles::new(permissions.clone()).at_each_check(move || {
        let n = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if n == 5 {
            permissions.revoke_on(CHAT, &scope).unwrap();
        }
    });
    let root = at(CHAT, &a.design, "Design", "");
    let before = wait(search(&a.b.files, &root, "match", false)).unwrap();
    assert_eq!(before.len(), 2);
    assert_eq!(
        err(wait(search(&files, &root, "match", false))),
        code::NOT_LINKED
    );
    assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 5);
    assert_eq!(
        err(wait(
            a.b.files
                .read(&at(CHAT, &a.design, "Design", "notes.md"), 99)
        )),
        code::NOT_LINKED
    );
}

/// A service with nowhere to keep what a change replaces changes
/// nothing: every folder is offered for reading only, every change is
/// refused, and nothing is changed.
#[test]
fn without_a_blob_store_every_folder_reads_only() {
    let a = arranged();
    let fs = &agents::EngineFiles::new(a.b.permissions.clone());
    assert!(fs.linked(&AppId::from(CHAT)).iter().all(|l| l.read_only));
    let notes = at(CHAT, &a.design, "Design", "notes.md");
    let to = at(CHAT, &a.design, "Design", "moved.md");
    assert_eq!(
        err(wait(fs.write(&notes, "x", false, None, &call(1)))),
        code::READ_ONLY
    );
    assert_eq!(err(wait(fs.rename(&notes, &to, &call(2)))), code::READ_ONLY);
    assert_eq!(err(wait(fs.trash(&notes, &call(3)))), code::READ_ONLY);
    assert!(!fs.reversible(&a.design));
    wait(fs.undo(&AppId::from(CHAT), &call(1))).expect("nothing to undo");
    wait(fs.forget(&[SessionId::from("s1")])).expect("nothing to forget");
    assert_eq!(wait(fs.read(&notes, 99)).as_deref(), Ok("one\ntwo\n"));
    assert_eq!(wait(fs.stat(&to)), Ok(None));
    // With one, the folder linked for changes is offered for them.
    let offered = a.b.files.linked(&AppId::from(CHAT));
    let writable: Vec<(&str, bool)> = offered
        .iter()
        .map(|l| (l.label.as_str(), l.read_only))
        .collect();
    assert_eq!(writable, [("Design", false), ("Archive", true)]);
    assert!(a.b.files.reversible(&a.design));
}

/// Beyond the contract: a relative link out, listing through a link out,
/// and `..` in a place.
#[test]
fn links_on_disk_never_lead_out() {
    let a = arranged();
    let (b, fs) = (&a.b, &a.b.files);
    b.symlink("Design", "out", b.base().join("outside"));
    b.symlink("Design", "peer", b.folder("Secret"));
    b.symlink("Design", "peer_rel", "../Secret");
    let rel = at(CHAT, &a.design, "Design", "peer_rel/key.txt");
    assert_eq!(err(wait(fs.read(&rel, 1 << 20))), code::OUTSIDE_FOLDER);
    for p in ["out", "peer", "peer_rel"] {
        let place = at(CHAT, &a.design, "Design", p);
        assert_eq!(err(wait(fs.list(&place))), code::OUTSIDE_FOLDER, "{p}");
    }
    // `..` in a place has no authority either.
    let up = at(CHAT, &a.design, "Design", "../Secret/key.txt");
    assert_eq!(err(wait(fs.read(&up, 99))), code::OUTSIDE_FOLDER);
}

/// The prefix canary: a folder `/a/b` grants nothing in `/a/bc`.
#[test]
fn a_folder_grants_nothing_in_a_sibling_that_starts_with_its_name() {
    let a = arranged();
    let (b, fs) = (&a.b, &a.b.files);
    b.put("Designer", "plan.md", SECRET.as_bytes());
    let design = b.folder("Design");
    b.symlink("Design", "full", format!("{}er/plan.md", design.display()));
    b.symlink("Design", "rel", "../Designer/plan.md");
    for p in ["full", "rel", "../Designer/plan.md"] {
        let place = at(CHAT, &a.design, "Design", p);
        assert_eq!(err(wait(fs.read(&place, 99))), code::OUTSIDE_FOLDER, "{p}");
    }
}

/// Beyond the contract: a read exactly at the limit, text that is not
/// UTF-8, a folder read as a file, what `stat` and `list` give.
#[test]
fn reads_are_text_and_within_the_limit() {
    let a = arranged();
    let (b, fs) = (&a.b, &a.b.files);
    let notes = at(CHAT, &a.design, "Design", "notes.md");
    assert_eq!(wait(fs.read(&notes, 8)).as_deref(), Ok("one\ntwo\n"));
    b.put("Design", "blob.bin", b"a\0b");
    b.put("Design", "latin.txt", &[0x61, 0xe9, 0x62]);
    for p in ["latin.txt", "icons"] {
        let place = at(CHAT, &a.design, "Design", p);
        assert_eq!(err(wait(fs.read(&place, 1 << 20))), code::NOT_TEXT, "{p}");
    }
    let file = wait(fs.stat(&notes)).unwrap().unwrap();
    assert_eq!(
        (file.name.as_str(), file.dir, file.size),
        ("notes.md", false, 8)
    );
    let icons = wait(fs.stat(&at(CHAT, &a.design, "Design", "icons")))
        .unwrap()
        .unwrap();
    assert_eq!(
        (icons.name.as_str(), icons.dir, icons.size),
        ("icons", true, 0)
    );
    let listed = wait(fs.list(&at(CHAT, &a.design, "Design", ""))).unwrap();
    let names: Vec<&str> = listed.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [".git", "blob.bin", "icons", "latin.txt", "notes.md"]
    );
    assert_eq!(err(wait(fs.list(&notes))), code::NOT_FOUND);
}

/// Beyond the contract: a folder found by its own name is marked a
/// folder, and a link out is never searched through.
#[test]
fn search_never_leads_out() {
    let a = arranged();
    let (b, fs) = (&a.b, &a.b.files);
    let icons = at(CHAT, &a.design, "Design", "icons");
    let own = wait(search(fs, &icons, "icons", false)).expect("a name search");
    assert!(own.iter().any(|h| h.path == "icons" && h.dir), "{own:?}");
    b.symlink("Design", "out", b.base().join("outside"));
    let root = at(CHAT, &a.design, "Design", "");
    let all = wait(search(fs, &root, "secret", false)).unwrap();
    assert!(all.is_empty(), "{all:?}");
    assert!(wait(search(fs, &root, "TOP", true)).unwrap().is_empty());
}

/// Beyond the contract: version control read directly, in any case.
#[test]
fn version_control_is_closed_through_a_link() {
    let a = arranged();
    let fs = &a.b.files;
    for path in [".git/config", ".GIT/config"] {
        let place = at(CHAT, &a.design, "Design", path);
        assert_eq!(err(wait(fs.read(&place, 99))), code::PROTECTED, "{path}");
    }
}

/// A linked folder moved away, or swapped for a link, is not reached.
#[test]
fn a_folder_swapped_for_a_link_is_not_reached() {
    let a = arranged();
    let (b, fs) = (&a.b, &a.b.files);
    let design = b.folder("Design");
    std::fs::rename(&design, design.with_file_name("Design-away")).unwrap();
    std::os::unix::fs::symlink(b.folder("Secret"), &design).unwrap();
    let key = at(CHAT, &a.design, "Design", "key.txt");
    assert_eq!(err(wait(fs.read(&key, 99))), code::NOT_FOUND);
}

/// The kit's eight tools are made over the service, and a path the
/// harness's resolver resolves is read through it.
#[tokio::test(flavor = "multi_thread")]
async fn the_kit_is_served_over_the_linked_folders() {
    let a = arranged();
    let fs: Arc<dyn FileSystem> = Arc::new(a.b.files.clone());
    let tools = FilesKit::new(Arc::clone(&fs)).tools();
    assert_eq!(tools.len(), 8);
    let app = AppId::from(CHAT);
    let linked = fs.linked(&app);
    let place = harness_toolkit::files::resolve(&app, &linked, "design/icons/home.svg").unwrap();
    assert_eq!(fs.read(&place, 99).await.as_deref(), Ok("<svg/>"));
}
