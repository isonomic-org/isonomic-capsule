// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A stop signal while the services are still starting stops the engine in
//! order: it is not the end of the process. The bundled services are
//! stand-in programs that never answer; the test speaks their protocols on
//! their sockets itself, and only once the engine has heard the signal.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use capsule_core::CapsulePaths;
use supervisor::cache::{self, CacheLayout};
use supervisor::postgres;

/// Writes its process id beside itself, then waits like a server.
const SERVER: &str = "#!/bin/sh\necho $$ > \"$0.started\"\nexec /bin/sleep 3600\n";
/// Stand-in first-time setup: creates the directory after `-D`.
const INITDB: &str = "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -D ] && d=\"$2\"; shift; done\nmkdir -p \"$d\" && echo 17 > \"$d/PG_VERSION\"\n";

fn stand_in(path: PathBuf, body: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    test_support::write_executable(&path, body);
    path
}

/// Poll `ready` until it holds. Fails if the engine exits first, or after
/// a minute.
fn wait_for(engine: &mut Child, what: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready() {
        if let Some(status) = engine.try_wait().unwrap() {
            panic!(
                "the engine ended ({status}, signal {:?}) before {what}",
                status.signal()
            );
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The database's side of the readiness probe: accept the startup message,
/// say ready, and answer each query ready again.
fn answer_as_database(mut stream: UnixStream) {
    let ready = [b'Z', 0, 0, 0, 5, b'I'];
    let mut len = [0u8; 4];
    if stream.read_exact(&mut len).is_err() {
        return;
    }
    let mut startup = vec![0u8; (u32::from_be_bytes(len) as usize).saturating_sub(4)];
    if stream.read_exact(&mut startup).is_err() {
        return;
    }
    // AuthenticationOk, then ReadyForQuery.
    let mut hello = vec![b'R', 0, 0, 0, 8, 0, 0, 0, 0];
    hello.extend_from_slice(&ready);
    if stream.write_all(&hello).is_err() {
        return;
    }
    let mut header = [0u8; 5];
    while stream.read_exact(&mut header).is_ok() {
        let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        let mut body = vec![0u8; len.saturating_sub(4)];
        if stream.read_exact(&mut body).is_err() || stream.write_all(&ready).is_err() {
            return;
        }
    }
}

/// The cache's side of the readiness probe.
fn answer_as_cache(mut stream: UnixStream) {
    let mut ping = [0u8; 64];
    while matches!(stream.read(&mut ping), Ok(n) if n > 0) {
        if stream.write_all(b"+PONG\r\n").is_err() {
            return;
        }
    }
}

/// Serve `answer` on `socket` from now on.
fn listen(socket: &Path, answer: fn(UnixStream)) {
    let listener = UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || answer(stream));
        }
    });
}

#[test]
fn a_stop_signal_during_a_slow_start_stops_the_engine_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let capsule = dir.path().join("capsule");
    let paths = CapsulePaths::new(&capsule);
    let triple = packaging::host_triple().unwrap();
    let bundle = packaging::Bundle::new(dir.path().join("bundle"), triple);
    let database = stand_in(bundle.binary(postgres::NAME, "bin/postgres"), SERVER);
    stand_in(bundle.binary(postgres::NAME, "bin/initdb"), INITDB);
    let cache_program = stand_in(bundle.binary(cache::SIDECAR, cache::PROGRAM), SERVER);

    let stderr = std::fs::File::create(dir.path().join("stderr")).unwrap();
    let mut engine = Command::new(env!("CARGO_BIN_EXE_isonomic-capsule"))
        .env_clear()
        .env("ISONOMIC_CAPSULE_DIR", &capsule)
        .env("ISONOMIC_BUNDLE_DIR", bundle.root())
        .env("HOME", dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let log = || {
        let file = std::fs::read_to_string(capsule.join("logs/engine.log")).unwrap_or_default();
        let early = std::fs::read_to_string(dir.path().join("stderr")).unwrap_or_default();
        format!("{early}{file}")
    };

    // Both services are running and neither answers: the start is slow.
    let pid = |program: &Path| -> Option<i32> {
        let file = format!("{}.started", program.display());
        std::fs::read_to_string(file).ok()?.trim().parse().ok()
    };
    wait_for(&mut engine, "the services to be started", || {
        pid(&database).is_some() && pid(&cache_program).is_some()
    });
    let services = [pid(&database).unwrap(), pid(&cache_program).unwrap()];
    // SAFETY (here and below): signal 0 sends nothing; it only asks
    // whether the process exists.
    let alive = |pid: i32| unsafe { libc::kill(pid, 0) == 0 };
    assert!(services.iter().all(|pid| alive(*pid)));
    // SAFETY: the pid is this test's own child, which has not been waited for.
    assert_eq!(unsafe { libc::kill(engine.id() as i32, libc::SIGTERM) }, 0);
    wait_for(&mut engine, "the engine to hear the signal", || {
        log().contains("received SIGTERM")
    });

    // Now the services answer, so their start settles and they can be
    // stopped the ordinary way.
    listen(
        &postgres::socket_path(&paths.service_socket_dir(postgres::NAME)),
        answer_as_database,
    );
    let cache_layout = CacheLayout {
        program: cache_program,
        data_dir: paths.service_dir(cache::NAME),
        socket_dir: paths.service_socket_dir(cache::NAME),
    };
    listen(&cache_layout.socket(), answer_as_cache);

    wait_for(&mut engine, "the engine to stop", || {
        log().lines().any(|l| l.ends_with("stopped"))
    });
    let status = engine.wait().unwrap();
    let log = log();
    assert!(status.success(), "{status}: {log}");
    let at = |line: &str| {
        log.find(line)
            .unwrap_or_else(|| panic!("no {line:?} in: {log}"))
    };
    // The order: the signal, no new connections, the agents host, the
    // model workers, the services, and only then the socket.
    let order = [
        at("received SIGTERM"),
        at("shutdown: no new connections"),
        at("shutdown: turns cancelled and their events written"),
        at("shutdown: model workers stopped"),
        at("shutdown: services stopped"),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{log}");
    assert!(
        !log.contains("did not finish"),
        "a step ran out of time: {log}"
    );
    // What the log says is what happened: both services are gone, the
    // socket file is removed, and the Capsule is free for the next engine.
    for service in services {
        assert!(!alive(service), "service {service} outlived the engine");
    }
    assert!(!paths.engine_socket().exists(), "{log}");
    assert!(!paths.window_socket().exists(), "{log}");
    let lock = std::fs::File::open(paths.engine_socket().with_extension("lock")).unwrap();
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open and owned by `lock` for this call.
        let free = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        assert!(free, "the single-engine lock is still held");
    }
}
