// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A made-up Capsule saved to a folder and restored on another computer.

use std::cell::Cell;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use archive::{
    apply, fetch, save, ArchiveKey, Destination, Error, Folder, Found, Head, PackId, Quiet,
    Refused, Saved,
};
use capsule_core::CapsulePaths;
use registry::{Grant, GrantStore, Store};
use rusqlite::Connection;

struct World {
    dir: tempfile::TempDir,
    key: ArchiveKey,
    to: Folder,
    old: CapsulePaths,
}

fn write(root: &Path, path: &str, bytes: &[u8]) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// Bytes that do not repeat.
fn made_up(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u8
    };
    std::iter::repeat_with(next).take(len).collect()
}

fn sql(paths: &CapsulePaths, text: &str) {
    drop(Store::open(&paths.registry_db()).unwrap());
    let conn = Connection::open(paths.registry_db()).unwrap();
    conn.execute_batch(text).unwrap();
}

fn count(paths: &CapsulePaths, query: &str) -> i64 {
    let conn = Connection::open(paths.registry_db()).unwrap();
    conn.query_row(query, [], |r| r.get(0)).unwrap()
}

fn approve(paths: &CapsulePaths, app: &str, manifest: &str, digest: &str) {
    let grant = Grant {
        app: app.into(),
        manifest: manifest.into(),
    };
    let store = GrantStore::open(&paths.registry_db()).unwrap();
    store.record(&grant, digest).unwrap();
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let old = CapsulePaths::new(dir.path().join("old"));
        approve(&old, "chat", "{\"v\":1}", "old-token");
        approve(&old, "docs", "{\"v\":1}", "old-docs-token");
        sql(
            &old,
            "INSERT INTO sessions (id, app, meta) VALUES ('s1', 'chat', '{}');
             INSERT INTO memories (id, scope, owner, current, normalized)
                 VALUES ('m1', 'user', '', 1, 'likes tea');
             INSERT INTO automations VALUES ('a1', 'chat', '{}', 1, NULL, 0, 0, 0);
             INSERT INTO settings VALUES ('chat', 'theme', '\"dark\"');
             INSERT INTO id_folders (app, name, path, access, resource)
                 VALUES ('chat', 'Work', '/old/work', 'read', x'01');
             INSERT INTO device_settings VALUES ('on', 'old');
             INSERT INTO id_resources VALUES (x'aa', 'space', 'chat', 'chat', NULL, x'aa');",
        );
        write(old.root(), "blobs/big", &made_up(1, 5 << 20));
        write(old.root(), "blobs/empty", b"");
        write(old.root(), "services/postgres/PG_VERSION", b"18\n");
        std::fs::create_dir_all(old.root().join("services/postgres/pg_notify")).unwrap();
        write(old.root(), "services/postgres/base/1", &made_up(2, 40_000));
        write(old.root(), "services/vector/storage/x", b"vectors");
        write(old.root(), "agents/workspaces/s1/run.sh", b"#!/bin/sh\n");
        let script = old.root().join("agents/workspaces/s1/run.sh");
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = old.root().join("agents/workspaces/s1/link");
        std::os::unix::fs::symlink("run.sh", link).unwrap();
        // Never saved.
        write(old.root(), "secrets/token.key", b"SECRET token key");
        write(old.root(), "identity/person.log", b"SECRET old identity");
        write(old.root(), "services/vector/api.key", b"SECRET api key");
        write(old.root(), "models/m.gguf", b"a model");
        write(old.root(), "logs/engine.log", b"a log");
        Self {
            key: ArchiveKey::generate(1).unwrap(),
            to: Folder::new(dir.path().join("backup")),
            old,
            dir,
        }
    }

    fn save(&self, last: Option<&Head>) -> Result<Saved, Error> {
        let quiet = Quiet::hold(&self.old)?;
        save(&quiet, &self.key, &self.to, last, "0.9.0", 1000)
    }

    /// A computer with an engine of its own that nobody has used yet.
    fn computer(&self, name: &str) -> CapsulePaths {
        let new = CapsulePaths::new(self.dir.path().join(name));
        approve(&new, "chat", "{\"v\":2}", "new-token");
        sql(&new, "INSERT INTO device_settings VALUES ('on', 'new');");
        write(new.root(), "secrets/token.key", b"new token key");
        write(new.root(), "identity/person.log", b"new identity");
        write(new.root(), "services/postgres/PG_VERSION", b"18\n");
        new
    }
}

/// Every file under `root`, but for the registry, whose bytes change.
fn files(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, at: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let name = path.strip_prefix(root).unwrap().display().to_string();
                out.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn another_computer_gets_everything_and_stays_itself() {
    let world = World::new();
    let saved = world.save(None).unwrap();
    assert_eq!((saved.head.number, saved.left_out.len()), (1, 0));

    let new = world.computer("new");
    fetch(&new, &world.key, &world.to, &saved.head).unwrap();
    assert_eq!(count(&new, "SELECT count(*) FROM sessions"), 0, "not yet");
    let quiet = Quiet::hold(&new).unwrap();
    let applied = apply(&quiet, "stamp").unwrap().unwrap();
    assert!(applied.set_aside.join("registry.db").is_file());

    for part in ["blobs", "services/postgres", "agents/workspaces"] {
        let (there, here) = (world.old.root().join(part), new.root().join(part));
        assert_eq!(files(&there), files(&here), "{part}");
    }
    assert!(new.root().join("services/postgres/pg_notify").is_dir());
    let script = new.root().join("agents/workspaces/s1/run.sh");
    let mode = std::fs::metadata(script).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    let link = std::fs::read_link(new.root().join("agents/workspaces/s1/link")).unwrap();
    assert_eq!(link, Path::new("run.sh"));
    let mode = std::fs::metadata(new.registry_db()).unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);

    for (what, query) in [
        ("the chat", "SELECT count(*) FROM sessions WHERE id = 's1'"),
        ("memory", "SELECT count(*) FROM memories WHERE id = 'm1'"),
        (
            "settings",
            "SELECT count(*) FROM settings WHERE key = 'theme'",
        ),
        (
            "an automation, off",
            "SELECT count(*) FROM automations WHERE enabled = 0",
        ),
        (
            "this computer's network",
            "SELECT value = 'new' FROM device_settings",
        ),
        (
            "the space",
            "SELECT count(*) FROM id_resources WHERE kind = 'space'",
        ),
    ] {
        assert_eq!(count(&new, query), 1, "{what}");
    }
    assert_eq!(count(&new, "SELECT count(*) FROM id_folders"), 0);

    // Its own ID and key; only its own tokens; both approvals.
    let read = |path: &str| std::fs::read(new.root().join(path)).unwrap();
    assert_eq!(read("identity/person.log"), b"new identity");
    assert_eq!(read("secrets/token.key"), b"new token key");
    let grants = GrantStore::open(&new.registry_db()).unwrap();
    assert_eq!(
        grants.find("new-token").unwrap().unwrap().manifest,
        "{\"v\":2}"
    );
    assert_eq!(grants.find("old-token").unwrap(), None);
    assert_eq!(grants.find("old-docs-token").unwrap(), None);
    assert_eq!(grants.all().unwrap().len(), 2);
}

#[test]
fn nothing_secret_or_readable_is_at_the_destination() {
    let world = World::new();
    world.save(None).unwrap();
    let all = files(&world.dir.path().join("backup"));
    assert!(all.len() >= 3);
    for word in [
        &b"SECRET"[..],
        b"likes tea",
        b"#!/bin/sh",
        b"registry.db",
        b"SQLite",
    ] {
        for (name, bytes) in &all {
            assert!(!bytes.windows(word.len()).any(|w| w == word), "{name}");
        }
    }
    // Not even sealed: the list names none of it. A restore shows it.
    let new = world.computer("new");
    let head = world.to.head(&capsule(&world.old)).unwrap().unwrap().head;
    fetch(&new, &world.key, &world.to, &head).unwrap();
    let fetched = files(&new.root().join("restore/files"));
    assert!(fetched.iter().all(|(_, b)| !b.starts_with(b"SECRET")));
    assert!(!fetched.iter().any(|(n, _)| n.starts_with("models")));
}

fn capsule(paths: &CapsulePaths) -> String {
    capsule_core::format::open(paths, "0.9.0")
        .unwrap()
        .capsule_id
}

#[test]
fn a_second_snapshot_sends_only_what_changed_and_the_first_still_restores() {
    let world = World::new();
    let first = world.save(None).unwrap();
    assert!(first.sent > 5 << 20);
    let same = world.save(Some(&first.head)).unwrap();
    assert!(same.sent < 20_000, "only the list: {}", same.sent);
    write(world.old.root(), "blobs/more", &made_up(3, 100_000));
    std::fs::remove_file(world.old.root().join("blobs/big")).unwrap();
    let third = world.save(Some(&same.head)).unwrap();
    assert!(
        third.sent > 100_000 && third.sent < 200_000,
        "{}",
        third.sent
    );
    assert_eq!(third.head.number, 3);

    for (name, head, big) in [("a", &first.head, true), ("b", &third.head, false)] {
        let new = world.computer(name);
        fetch(&new, &world.key, &world.to, head).unwrap();
        apply(&Quiet::hold(&new).unwrap(), "s").unwrap().unwrap();
        assert_eq!(new.root().join("blobs/big").exists(), big);
        assert_eq!(new.root().join("blobs/more").exists(), !big);
    }
}

/// Fails after some calls, as a lost connection does.
struct Weak<'a> {
    to: &'a Folder,
    left: Cell<u32>,
}

impl Weak<'_> {
    fn call(&self) -> Result<(), Refused> {
        match self.left.get() {
            0 => Err(Refused::Other("the connection was lost".into())),
            n => {
                self.left.set(n - 1);
                Ok(())
            }
        }
    }
}

impl Destination for Weak<'_> {
    fn has(&self, ids: &[PackId]) -> Result<Vec<bool>, Refused> {
        self.call().and_then(|()| self.to.has(ids))
    }
    fn put_pack(&self, id: PackId, bytes: &[u8]) -> Result<(), Refused> {
        self.call().and_then(|()| self.to.put_pack(id, bytes))
    }
    fn get_pack(&self, id: PackId) -> Result<Vec<u8>, Refused> {
        self.call().and_then(|()| self.to.get_pack(id))
    }
    fn head(&self, capsule: &str) -> Result<Option<Found>, Refused> {
        self.call().and_then(|()| self.to.head(capsule))
    }
    fn put_head(&self, capsule: &str, after: Option<&Head>, next: &Head) -> Result<(), Refused> {
        self.call()
            .and_then(|()| self.to.put_head(capsule, after, next))
    }
}

#[test]
fn a_save_or_a_fetch_cut_short_at_any_call_leaves_the_last_snapshot_and_can_go_on() {
    let world = World::new();
    // More than one pack.
    write(world.old.root(), "blobs/huge", &made_up(4, 33 << 20));
    let first = world.save(None).unwrap();
    write(world.old.root(), "blobs/more", &made_up(5, 1000));
    let quiet = Quiet::hold(&world.old).unwrap();
    let mut cut = 0;
    let second = loop {
        let weak = Weak {
            to: &world.to,
            left: Cell::new(cut),
        };
        let last = Some(&first.head);
        match save(&quiet, &world.key, &weak, last, "0.9.0", 2000) {
            Ok(saved) => break saved,
            Err(Error::Destination(_)) => {}
            Err(e) => panic!("{e}"),
        }
        let found = world.to.head(&capsule(&world.old)).unwrap().unwrap();
        assert_eq!(found.head, first.head);
        cut += 1;
    };
    assert!(cut >= 5, "{cut}");

    // The list, then a pack more each time.
    let new = world.computer("new");
    let mut tries = 0;
    let fetched = loop {
        let weak = Weak {
            to: &world.to,
            left: Cell::new(2),
        };
        match fetch(&new, &world.key, &weak, &second.head) {
            Ok(fetched) => break fetched,
            Err(Error::Destination(_)) => tries += 1,
            Err(e) => panic!("{e}"),
        }
        assert!(apply(&Quiet::hold(&new).unwrap(), "s").unwrap().is_none());
    };
    assert!(tries >= 2 && fetched.packs <= 1, "{tries} {fetched:?}");
    apply(&Quiet::hold(&new).unwrap(), "s").unwrap().unwrap();
    let blobs = |paths: &CapsulePaths| files(&paths.blobs_dir());
    assert!(blobs(&new) == blobs(&world.old));
}

#[test]
fn another_writer_and_a_destination_that_went_back_are_noticed() {
    let world = World::new();
    let first = world.save(None).unwrap();
    let Err(Error::Conflict(theirs)) = world.save(None) else {
        panic!("a snapshot nobody here knows of was written over");
    };
    assert_eq!(*theirs, first.head);
    let second = world.save(Some(&first.head)).unwrap();
    assert!(matches!(
        world.save(Some(&first.head)),
        Err(Error::Conflict(_))
    ));
    let heads = world
        .dir
        .path()
        .join("backup/heads")
        .join(capsule(&world.old));
    std::fs::remove_file(heads.join("2.json")).unwrap();
    assert!(matches!(
        world.save(Some(&second.head)),
        Err(Error::WentBack)
    ));
    std::fs::remove_dir_all(heads).unwrap();
    assert!(matches!(
        world.save(Some(&second.head)),
        Err(Error::WentBack)
    ));
}

#[test]
fn a_used_computer_a_wrong_key_and_a_damaged_pack_are_refused_and_change_nothing() {
    let world = World::new();
    let head = world.save(None).unwrap().head;
    let new = world.computer("new");
    let before = files(new.root());
    let get = |key: &ArchiveKey| fetch(&new, key, &world.to, &head);
    assert!(matches!(
        get(&ArchiveKey::new(1, [0; 32])),
        Err(Error::WrongKey)
    ));
    assert!(matches!(
        get(&ArchiveKey::new(2, *world.key.expose())),
        Err(Error::WrongKey)
    ));
    let packs = world.dir.path().join("backup/packs");
    for entry in std::fs::read_dir(&packs).unwrap() {
        let path = entry.unwrap().path();
        let good = std::fs::read(&path).unwrap();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        std::fs::write(&path, bad).unwrap();
        assert!(matches!(get(&world.key), Err(Error::BadBackup(_))));
        assert!(apply(&Quiet::hold(&new).unwrap(), "s").unwrap().is_none());
        std::fs::write(&path, good).unwrap();
    }
    std::fs::remove_dir_all(new.root().join("restore")).unwrap();
    let kept = |all: Vec<(String, Vec<u8>)>| -> Vec<_> {
        let changes = |n: &str| n.starts_with("registry.db") || n.starts_with("run/");
        all.into_iter().filter(|(n, _)| !changes(n)).collect()
    };
    assert_eq!(kept(files(new.root())), kept(before));

    // Used between the fetch and putting it in place.
    get(&world.key).unwrap();
    sql(
        &new,
        "INSERT INTO sessions (id, app, meta) VALUES ('mine', 'chat', '{}');",
    );
    let quiet = Quiet::hold(&new).unwrap();
    assert!(matches!(apply(&quiet, "s"), Err(Error::NotFresh)));
    assert!(matches!(get(&world.key), Err(Error::NotFresh)));
    assert_eq!(count(&new, "SELECT count(*) FROM sessions"), 1);
}

#[test]
fn a_capsule_in_use_or_not_stopped_cleanly_or_damaged_is_not_saved() {
    let world = World::new();
    let held = Quiet::hold(&world.old).unwrap();
    assert!(matches!(world.save(None), Err(Error::Running)));
    drop(held);
    let pid = world.old.root().join("services/postgres/postmaster.pid");
    std::fs::write(&pid, "1").unwrap();
    assert!(matches!(world.save(None), Err(Error::DatabaseNotStopped)));
    std::fs::remove_file(pid).unwrap();
    let first = world.save(None).unwrap();
    std::fs::write(world.old.registry_db(), made_up(9, 9000)).unwrap();
    assert!(world.save(Some(&first.head)).is_err());
    let found = world.to.head(&capsule(&world.old)).unwrap().unwrap();
    assert_eq!(found.head, first.head);
}
