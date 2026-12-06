// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine binary's own start and the vector database, which is on the
//! lazy tier and so is not started by it.
//!
//! - One left running by an engine that died is stopped at this start, not
//!   at its first use.
//! - A folder or key that cannot be made does not stop the engine.
//!
//! Hermetic: the bundle holds stand-ins. First-time database setup makes an
//! empty cluster folder, the database and the cache exit at once (the
//! engine carries on without them), and the vector database is a copy of
//! this test program that waits, since only a program of the bundled
//! one's name counts as left running.

#![cfg(unix)]

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use capsule_core::CapsulePaths;
use supervisor::{cache, postgres, vector};

const STAND_IN: &str = "ISONOMIC_TEST_VECTOR_STAND_IN";
const STAND_IN_ARGS: [&str; 3] = ["--ignored", "--exact", "stand_in_vector_database"];
/// An upper bound only: every wait ends as soon as what it waits for is so.
const WAIT: Duration = Duration::from_secs(60);

/// The stand-in vector database: it waits to be stopped.
#[test]
#[ignore = "the stand-in vector database, run by the tests here"]
fn stand_in_vector_database() {
    if std::env::var_os(STAND_IN).is_some() {
        std::thread::sleep(Duration::from_secs(120));
    }
}

/// A bundle of stand-ins, each where the app keeps a single program.
fn bundle(root: &Path) -> PathBuf {
    let bundle = root.join("bundle");
    let program = |sidecar: &str, program: &str| {
        let path = bundle.join(sidecar).join(program);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    };
    test_support::write_executable(
        &program(postgres::NAME, "bin/initdb"),
        "#!/bin/sh\n/bin/mkdir -p \"$2\" && echo 18 > \"$2/PG_VERSION\"\n",
    );
    test_support::write_executable(
        &program(postgres::NAME, "bin/postgres"),
        "#!/bin/sh\nexit 1\n",
    );
    test_support::write_executable(
        &program(cache::SIDECAR, cache::PROGRAM),
        "#!/bin/sh\nexit 1\n",
    );
    test_support::copy_executable(
        &std::env::current_exe().unwrap(),
        &program(vector::SIDECAR, vector::PROGRAM),
    );
    bundle
}

/// The engine binary on `capsule`, with the stand-in bundle.
struct Engine {
    child: Child,
    log: PathBuf,
}

impl Engine {
    fn start(capsule: &Path, bundle: &Path) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_isonomic-capsule"))
            .env_clear()
            .env("ISONOMIC_CAPSULE_DIR", capsule)
            .env("ISONOMIC_BUNDLE_DIR", bundle)
            .env("HOME", capsule)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            child,
            log: capsule.join("logs/engine.log"),
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Wait for a line of the engine's log. The engine must still be running.
    fn wait_for(&mut self, line: &str) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let log = self.log();
            if log.contains(line) {
                return log;
            }
            let ended = self.child.try_wait().unwrap();
            assert!(ended.is_none(), "the engine ended ({ended:?}): {log}");
            assert!(Instant::now() < deadline, "no {line:?} in: {log}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Past its start: the core services were tried and it serves on.
    fn wait_until_serving(&mut self) -> String {
        self.wait_for("core services did not start")
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_vector_database_left_running_is_stopped_when_the_next_engine_starts() {
    let dir = tempfile::tempdir().unwrap();
    let capsule = dir.path().join("capsule");
    let bundle = bundle(dir.path());
    let paths = CapsulePaths::new(&capsule);
    paths.create_dirs().unwrap();

    // What an engine that died left: the program, in its own process
    // group, and its pid where that engine noted it.
    let mut left = Command::new(bundle.join(vector::SIDECAR).join(vector::PROGRAM))
        .args(STAND_IN_ARGS)
        .env(STAND_IN, "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = left.id();
    let pid_file = paths.run_dir().join("vector.pid");
    std::fs::write(&pid_file, format!("{pid}\n")).unwrap();
    let (ended, when_ended) = mpsc::channel();
    std::thread::spawn(move || ended.send(left.wait()));

    let mut engine = Engine::start(&capsule, &bundle);
    // Nothing asks for the vector database, and still it is stopped.
    let status = when_ended
        .recv_timeout(WAIT)
        .unwrap_or_else(|_| panic!("still running: {}", engine.log()))
        .unwrap();
    assert!(
        !status.success(),
        "it was stopped, it did not end: {status}"
    );
    let line = format!("vector: stopped one left running by an earlier engine (pid {pid})");
    engine.wait_for(&line);
    let log = engine.wait_until_serving();
    assert!(!pid_file.exists(), "{log}");
    // Registered: its folder and key are made and its log is opened. The
    // program itself is not started, so no config is written, nothing is
    // logged and no pid is noted.
    let folder = paths.service_dir(vector::NAME);
    assert_eq!(
        std::fs::read_to_string(folder.join("api.key"))
            .unwrap()
            .len(),
        64
    );
    assert!(!folder.join("vector.yaml").exists(), "{log}");
    let own_log = std::fs::read_to_string(paths.logs_dir().join("vector.log")).unwrap();
    assert_eq!(own_log, "", "{log}");
}

#[test]
fn a_vector_folder_that_cannot_be_made_does_not_stop_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let capsule = dir.path().join("capsule");
    let bundle = bundle(dir.path());
    let paths = CapsulePaths::new(&capsule);
    paths.create_dirs().unwrap();
    // A file where its folder belongs.
    std::fs::write(paths.service_dir(vector::NAME), "in the way").unwrap();

    let mut engine = Engine::start(&capsule, &bundle);
    engine.wait_for("vector: its folder or key could not be made");
    let log = engine.wait_until_serving();
    assert!(log.contains("listening on"), "{log}");
    assert!(!log.contains("fatal"), "{log}");
}
