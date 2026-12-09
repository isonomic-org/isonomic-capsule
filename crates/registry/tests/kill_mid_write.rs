// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An engine killed with SIGKILL in the middle of registry writes, then
//! started again on the same file, over several rounds.
//!
//! The engine is this test binary run again as a child: several threads
//! record grants and restarts through the one store as fast as they can,
//! and after each write is acknowledged note how many were, in a side file
//! of their own (synced). The parent kills the child once every writer
//! has had a set number of writes acknowledged, a number that grows from
//! round to round, so what is covered does not hang on timing. It then opens the registry as the engine does:
//! the check that sets a damaged file aside first, then the store. Nothing
//! may be set aside, every acknowledged write must be there, and writes
//! must carry on.
//!
//! `registry_writer_child` is not a test of its own. More rounds:
//!
//!     ISONOMIC_TEST_KILL_ROUNDS=20 cargo test -p registry --test kill_mid_write

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use registry::check::{check_or_set_aside, inspect};
use registry::{Grant, GrantStore, ServiceRegistry};

const CHILD_ROOT: &str = "ISONOMIC_TEST_REGISTRY_KILL";
const CHILD_ROUND: &str = "ISONOMIC_TEST_REGISTRY_KILL_ROUND";
const GRANT_THREADS: usize = 3;
const SERVICE: &str = "cache";

fn db(root: &Path) -> PathBuf {
    root.join("registry.db")
}

fn app(round: usize, thread: usize, n: u64) -> String {
    format!("com.isonomic.kill.r{round}.t{thread}.n{n}")
}

fn digest(round: usize, thread: usize, n: u64) -> String {
    format!("digest-{round}-{thread}-{n}")
}

/// A manifest big enough that commits fill pages and the log checkpoints.
fn manifest(app: &str) -> String {
    format!("{{\"id\":\"{app}\",\"pad\":\"{}\"}}", "m".repeat(3000))
}

/// The side file a writer notes its acknowledged count in.
fn acks(root: &Path, round: usize, writer: &str) -> PathBuf {
    root.join(format!("acks-r{round}-{writer}"))
}

fn read_acks(path: &Path) -> u64 {
    match std::fs::read(path) {
        Ok(bytes) if bytes.len() >= 8 => u64::from_le_bytes(bytes[..8].try_into().unwrap()),
        _ => 0,
    }
}

/// Note `count` acknowledged writes, synced before the next one starts.
struct Acks(std::fs::File);

impl Acks {
    fn open(path: &Path) -> Self {
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)
            .unwrap();
        Self(file)
    }
    fn note(&self, count: u64) {
        self.0.write_all_at(&count.to_le_bytes(), 0).unwrap();
        self.0.sync_data().unwrap();
    }
}

/// Records grants and restarts until it is killed.
#[test]
#[ignore = "the child of the kill test"]
fn registry_writer_child() {
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        return;
    };
    let root = PathBuf::from(root);
    let round: usize = std::env::var(CHILD_ROUND).unwrap().parse().unwrap();
    let (failed, failure) = std::sync::mpsc::channel::<String>();
    for thread in 0..GRANT_THREADS {
        let (root, failed) = (root.clone(), failed.clone());
        std::thread::spawn(move || {
            let grants = GrantStore::open(&db(&root)).unwrap();
            let acks = Acks::open(&acks(&root, round, &format!("t{thread}")));
            let mut n = 0u64;
            loop {
                let app = app(round, thread, n);
                let grant = Grant {
                    manifest: manifest(&app),
                    app,
                };
                if let Err(e) = grants.record(&grant, &digest(round, thread, n)) {
                    let _ = failed.send(format!("grant {n} of thread {thread}: {e}"));
                    return;
                }
                n += 1;
                acks.note(n);
            }
        });
    }
    let restarts = failed;
    std::thread::spawn(move || {
        let services = ServiceRegistry::open(&db(&root)).unwrap();
        let acks = Acks::open(&acks(&root, round, "restarts"));
        let mut n = 0u64;
        loop {
            if let Err(e) = services.record_restart(SERVICE) {
                let _ = restarts.send(format!("restart {n}: {e}"));
                return;
            }
            n += 1;
            acks.note(n);
        }
    });
    // A writer only ever stops on a failed write.
    panic!("{}", failure.recv().unwrap());
}

fn spawn_child(root: &Path, round: usize) -> std::process::Child {
    let exe = std::env::current_exe().unwrap();
    Command::new(exe)
        .args([
            "--exact",
            "registry_writer_child",
            "--ignored",
            "--nocapture",
        ])
        .env_clear()
        .env(CHILD_ROOT, root)
        .env(CHILD_ROUND, round.to_string())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// How many acknowledged writes each writer of `round` makes before the kill.
fn kill_after(round: usize) -> u64 {
    8 + 5 * round as u64
}

/// Wait until every writer of `round` has had `target` writes acknowledged.
/// The time limit only catches a child that is stuck; the poll interval
/// does not decide when the kill comes, the acknowledged count does.
fn wait_for_acks(root: &Path, round: usize, target: u64, child: &mut std::process::Child) {
    let limit = Instant::now() + Duration::from_secs(120);
    let writers: Vec<String> = (0..GRANT_THREADS)
        .map(|t| format!("t{t}"))
        .chain(["restarts".to_string()])
        .collect();
    while !writers
        .iter()
        .all(|w| read_acks(&acks(root, round, w)) >= target)
    {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("round {round}: the child exited mid-run: {status}");
        }
        assert!(
            Instant::now() < limit,
            "round {round}: fewer than {target} writes acknowledged"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_engine_killed_mid_write_keeps_every_acknowledged_write() {
    let rounds: usize = std::env::var("ISONOMIC_TEST_KILL_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(5);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let unreadable = root.join("unreadable");
    // Restarts the registry holds that someone was told of: the children's
    // acknowledged ones and the parent's own.
    let mut restarts = 0u64;
    for round in 0..rounds {
        let mut child = spawn_child(root, round);
        let target = kill_after(round);
        wait_for_acks(root, round, target, &mut child);
        child.kill().unwrap(); // SIGKILL
        let status = child.wait().unwrap();
        assert!(!status.success(), "round {round}: the child was not killed");

        // As the engine starts: the check first, nothing set aside.
        let checked = inspect(&db(root), Duration::ZERO).unwrap();
        assert_eq!(checked, None, "round {round}");
        let set = check_or_set_aside(&db(root), &unreadable, "x").unwrap();
        assert_eq!(set, None, "round {round}: the registry was set aside");
        assert!(!unreadable.exists());

        let grants = GrantStore::open(&db(root)).unwrap();
        let services = ServiceRegistry::open(&db(root)).unwrap();
        let held: HashSet<String> = grants.all().unwrap().into_iter().map(|g| g.app).collect();
        let mut acked_total = 0;
        for thread in 0..GRANT_THREADS {
            let acked = read_acks(&acks(root, round, &format!("t{thread}")));
            acked_total += acked;
            assert!(
                acked >= target,
                "round {round}: thread {thread} acked {acked}"
            );
            for n in 0..acked {
                let app = app(round, thread, n);
                assert!(
                    held.contains(&app),
                    "round {round}: acknowledged {app} lost"
                );
                let found = grants.find(&digest(round, thread, n)).unwrap();
                let found = found.unwrap_or_else(|| panic!("round {round}: {app}'s token lost"));
                assert_eq!(found.manifest, manifest(&app));
            }
            // At most the one write in flight when the kill came is extra.
            assert!(
                !held.contains(&app(round, thread, acked + 1)),
                "round {round}"
            );
        }
        for earlier in 0..round {
            let kept = grants.find(&format!("parent-{earlier}")).unwrap();
            assert!(
                kept.is_some(),
                "round {round}: round {earlier}'s grant lost"
            );
        }
        let acked = read_acks(&acks(root, round, "restarts"));
        let count = u64::from(services.get(SERVICE).unwrap().unwrap().restart_count);
        assert!(
            count >= restarts + acked && count <= restarts + acked + 1,
            "round {round}: {count} restarts held, {restarts} before and {acked} acknowledged"
        );
        restarts = count;

        // Writes carry on, and are there to read.
        let mine = format!("com.isonomic.kill.parent.r{round}");
        let grant = Grant {
            manifest: manifest(&mine),
            app: mine.clone(),
        };
        grants.record(&grant, &format!("parent-{round}")).unwrap();
        assert_eq!(
            grants
                .find(&format!("parent-{round}"))
                .unwrap()
                .unwrap()
                .app,
            mine
        );
        services.record_restart(SERVICE).unwrap();
        restarts += 1;
        assert_eq!(
            u64::from(services.get(SERVICE).unwrap().unwrap().restart_count),
            restarts
        );
        println!("round {round}: {acked_total} grants and {acked} restarts acknowledged");
        // Closed before the next engine opens it.
        drop((grants, services));
    }
}
