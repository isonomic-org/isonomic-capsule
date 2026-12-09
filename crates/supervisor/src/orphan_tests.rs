// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for services an earlier engine left running: found by the pid file
//! or the service's own file, stopped before the new start, and a reused
//! pid that runs something else left alone. Included from `service.rs`
//! beside `service_tests.rs`, whose stand-ins they share.

use super::tests::{spawn_pong_server, test_config, wait_until_gone};
use super::*;

/// Set only for the stand-in below, so `--ignored` runs don't sit in it.
const STAND_IN: &str = "ISONOMIC_TEST_STAND_IN";
/// Arguments that make a copy of this test program run only the stand-in.
const STAND_IN_ARGS: [&str; 3] = [
    "--ignored",
    "--exact",
    "service::orphan_tests::stand_in_service",
];

/// A long-running program for the orphan tests, reached by copying this test
/// binary under the service's name. A script would show up as its shell, and
/// a copy of a system tool may be one multi-call program that only works
/// under its own name.
#[test]
#[ignore]
fn stand_in_service() {
    if std::env::var_os(STAND_IN).is_some() {
        std::thread::sleep(Duration::from_secs(30));
    }
}

fn stand_in(dir: &std::path::Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    test_support::copy_executable(&std::env::current_exe().unwrap(), &path);
    path
}

fn stand_in_config(program: PathBuf, port: u16, pid_file: PathBuf) -> ServiceConfig {
    let (mut config, _) = test_config(program, port, false);
    config.args = STAND_IN_ARGS.iter().map(|a| a.to_string()).collect();
    config.env = ChildEnv::minimal().with(STAND_IN, "1");
    config.pid_file = Some(pid_file);
    config
}

/// Start `program` the way an earlier engine did (its own process group)
/// and reap it when it exits, so a stopped one doesn't linger as a zombie.
fn earlier_engines(program: &std::path::Path) -> u32 {
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new(program)
        .args(STAND_IN_ARGS)
        .env(STAND_IN, "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    pid
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_left_running_by_an_earlier_engine_is_stopped_first() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, _server) = spawn_pong_server().await;
    let program = stand_in(dir.path(), "cache-server");
    let old = earlier_engines(&program);
    let pid_file = dir.path().join("run").join("cache.pid");
    std::fs::create_dir_all(pid_file.parent().unwrap()).unwrap();
    std::fs::write(&pid_file, format!("{old}\n")).unwrap();
    assert!(
        !wait_until_gone(old, Duration::from_millis(200)).await,
        "it runs"
    );

    let config = stand_in_config(program, addr.port(), pid_file.clone());
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();

    assert!(wait_until_gone(old, Duration::from_secs(5)).await);
    assert!(sup
        .last_logs()
        .iter()
        .any(|line| line.contains(&format!("left running by an earlier engine (pid {old})"))));
    let new = sup.pid().await.unwrap();
    assert_ne!(new, old);
    let noted = std::fs::read_to_string(&pid_file).unwrap();
    assert_eq!(noted.trim(), new.to_string());

    sup.stop().await;
    assert!(!pid_file.exists(), "a deliberate stop leaves no record");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_its_pid_file_gone_a_left_service_is_found_by_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, _server) = spawn_pong_server().await;
    let program = stand_in(dir.path(), "postgres");
    let old = earlier_engines(&program);
    // The run directory was cleaned; the service's own file remains.
    let own = dir.path().join("postmaster.pid");
    std::fs::write(&own, format!("{old}\n/the/data/dir\n")).unwrap();
    let mut config = stand_in_config(program, addr.port(), dir.path().join("run/postgres.pid"));
    config.own_pid_file = Some(own);
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();
    assert!(
        wait_until_gone(old, Duration::from_secs(5)).await,
        "stopped first"
    );
    assert_ne!(sup.pid().await.unwrap(), old);
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reused_pid_running_something_else_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, _server) = spawn_pong_server().await;
    let stranger = earlier_engines(&stand_in(dir.path(), "someone-else"));
    let pid_file = dir.path().join("cache.pid");
    std::fs::write(&pid_file, format!("{stranger}\n")).unwrap();
    assert!(
        !wait_until_gone(stranger, Duration::from_millis(200)).await,
        "it runs"
    );

    let config = stand_in_config(stand_in(dir.path(), "cache-server"), addr.port(), pid_file);
    let sup = ServiceSupervisor::new(config, None);
    sup.start().await.unwrap();

    assert!(!wait_until_gone(stranger, Duration::from_millis(300)).await);
    sup.stop().await;
    unsafe {
        libc::kill(stranger as libc::pid_t, libc::SIGKILL);
    }
}

/// After a restart of the computer the pid in a stale file may be the
/// person's own server of the same name: it started after the file was
/// written, so it is left alone. The reaping is done when `start` returns.
#[tokio::test(flavor = "multi_thread")]
async fn a_reused_pid_that_started_after_its_pid_file_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, _server) = spawn_pong_server().await;
    let program = stand_in(dir.path(), "cache-server");
    let theirs = earlier_engines(&program);
    let pid_file = dir.path().join("cache.pid");
    std::fs::write(&pid_file, format!("{theirs}\n")).unwrap();
    let before_the_restart = std::time::SystemTime::now() - Duration::from_secs(3600);
    let file = std::fs::File::options()
        .write(true)
        .open(&pid_file)
        .unwrap();
    file.set_modified(before_the_restart).unwrap();

    let sup = ServiceSupervisor::new(stand_in_config(program, addr.port(), pid_file), None);
    sup.start().await.unwrap();
    assert_eq!(
        unsafe { libc::kill(theirs as libc::pid_t, 0) },
        0,
        "it runs"
    );
    assert!(!sup.last_logs().iter().any(|l| l.contains("earlier engine")));
    sup.stop().await;
    unsafe {
        libc::kill(-(theirs as libc::pid_t), libc::SIGKILL);
    }
}
