// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The vector database as the engine registers it (`vector::register`): on
//! the lazy tier, with its log and pid file. The engine binary's own start
//! is in `bin/isonomic-capsule/tests/vector_engine.rs`.
//!
//! Hermetic. The bundled program is a stand-in: a script that takes the
//! real program's arguments (`--config-path <file>`) and runs this test
//! program's `stand_in_vector_database`, a small server speaking the real
//! one's HTTP interface from the config file the engine wrote:
//!
//! - it refuses to start unless that file binds loopback only, turns the
//!   second listener and telemetry off, and names a key;
//! - `GET /readyz` answers without a key, as the real one's does;
//! - everything else needs the key (`api-key`), else 401;
//! - collections are files under the configured storage path;
//! - on the termination signal it notes a clean stop and exits.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use capsule_core::{CapsulePaths, Profile, ServiceState, Tier};
use registry::ServiceRegistry;
use supervisor::vector::{self, VectorLayout};
use supervisor::{Endpoint, LazyError, Readiness, ServiceSupervisor, Stack};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The config file's path, for the stand-in only.
const STAND_IN: &str = "ISONOMIC_TEST_VECTOR_CONFIG";
const WAIT: Duration = Duration::from_secs(30);

/// The bundled program's stand-in, under the real one's name.
fn stand_in(root: &Path) -> PathBuf {
    let bundle = root.join("bundle");
    std::fs::create_dir_all(&bundle).unwrap();
    let program = bundle.join(vector::PROGRAM);
    let body = format!(
        "#!/bin/sh\n[ \"$1\" = \"--config-path\" ] || exit 64\n\
         {STAND_IN}=\"$2\" exec \"{}\" --ignored --exact stand_in_vector_database\n",
        std::env::current_exe().unwrap().display()
    );
    test_support::write_executable(&program, body);
    program
}

struct Engine {
    stack: Stack,
    registry: Arc<ServiceRegistry>,
    paths: CapsulePaths,
    layout: VectorLayout,
    key: String,
}

impl Engine {
    fn vector(&self) -> &Arc<ServiceSupervisor> {
        self.stack.get(vector::NAME).unwrap()
    }

    async fn endpoint(&self) -> Endpoint {
        self.vector().endpoint().await.unwrap()
    }
}

/// Register the vector database with the engine binary's own call
/// (`vector::register`). Only the pacing differs: no wait before a restart,
/// and quick probes.
async fn engine(root: &Path) -> Engine {
    let paths = CapsulePaths::new(root.join("capsule"));
    paths.create_dirs().unwrap();
    let layout = VectorLayout {
        program: stand_in(root),
        data_dir: paths.service_dir(vector::NAME),
    };
    let registry = Arc::new(ServiceRegistry::in_memory().unwrap());
    let mut stack = Stack::new(Some(Arc::clone(&registry)));
    let pace = |service: &mut supervisor::ServiceConfig| {
        service.backoff = |_| Duration::ZERO;
        service.probe_interval = Duration::from_millis(25);
        service.steady_probe_interval = Duration::from_secs(3600);
    };
    let made = vector::register_with(&mut stack, &layout, Profile::Low, &paths, pace).await;
    assert_eq!(made.stopped, None, "nothing was left running");
    made.service.expect("registered");
    let key = std::fs::read_to_string(layout.key_path())
        .unwrap()
        .trim()
        .to_string();
    Engine {
        stack,
        registry,
        paths,
        layout,
        key,
    }
}

/// One HTTP request; the status and the body.
async fn call(endpoint: &Endpoint, method: &str, path: &str, key: Option<&str>) -> (u16, String) {
    let mut stream = endpoint.connect().await.unwrap();
    let auth = key.map_or(String::new(), |key| format!("api-key: {key}\r\n"));
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\n{auth}Content-Length: 0\r\nConnection: close\r\n\r\n",
        endpoint.host_header()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    let status = reply.split(' ').nth(1).and_then(|code| code.parse().ok());
    let body = reply.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    (status.unwrap_or(0), body.to_string())
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// The key with its first character changed: the right length and alphabet.
fn wrong(key: &str) -> String {
    let first = if key.starts_with('0') { "1" } else { "0" };
    format!("{first}{}", &key[1..])
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_idle_until_first_use_then_starts_and_is_ready() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path()).await;

    // The engine's start leaves the lazy tier alone.
    engine.stack.start_tier_0_1().await.unwrap();
    assert_eq!(engine.vector().state(), ServiceState::Stopped);
    assert_eq!(engine.vector().pid().await, None);
    assert!(supervisor::stack::idle_lazy(
        Tier::T2,
        engine.vector().state()
    ));
    assert!(!engine.layout.config_path().exists());

    engine.stack.ensure_started(vector::NAME).await.unwrap();
    assert_eq!(engine.vector().state(), ServiceState::Healthy);
    let pid = engine.vector().pid().await.expect("a running program");
    assert!(alive(pid));

    // Loopback, on a port the engine picked and recorded.
    let endpoint = engine.endpoint().await;
    let Endpoint::Tcp(addr) = &endpoint else {
        panic!("not a TCP endpoint: {endpoint}");
    };
    assert!(addr.ip().is_loopback(), "{addr}");
    assert_ne!(addr.port(), 0);
    let row = engine.registry.get(vector::NAME).unwrap().unwrap();
    assert_eq!(row.port, Some(addr.port()));
    assert_eq!(row.state, "healthy");
    let config = std::fs::read_to_string(engine.layout.config_path()).unwrap();
    assert!(
        config.contains(&format!("http_port: {}", addr.port())),
        "{config}"
    );
    assert!(!config.contains('{'), "unsubstituted: {config}");

    // Ready: the real protocol's probe, and no key needed for it.
    let ready = Readiness::Http {
        path: "/readyz".to_string(),
    };
    assert!(ready.check(&endpoint, Duration::from_secs(5)).await);
    assert_eq!(call(&endpoint, "GET", "/readyz", None).await.0, 200);

    // A second use starts nothing new.
    engine.stack.ensure_started(vector::NAME).await.unwrap();
    assert_eq!(engine.vector().pid().await, Some(pid));
    assert_eq!(engine.vector().restart_total(), 0);
    engine.stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_key_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path()).await;
    engine.stack.ensure_started(vector::NAME).await.unwrap();
    let endpoint = engine.endpoint().await;

    let (status, body) = call(&endpoint, "GET", "/collections", None).await;
    assert_eq!(status, 401, "no key: {body}");
    let wrong = wrong(&engine.key);
    assert_ne!(wrong, engine.key);
    for (method, path) in [("GET", "/collections"), ("PUT", "/collections/notes")] {
        let (status, body) = call(&endpoint, method, path, Some(&wrong)).await;
        assert_eq!(status, 401, "{method} {path} with a wrong key: {body}");
    }
    let (status, _) = call(&endpoint, "GET", "/collections", Some("")).await;
    assert_eq!(status, 401, "an empty key");

    // The refused write made nothing; the right key reads and writes.
    let (status, body) = call(&endpoint, "GET", "/collections", Some(&engine.key)).await;
    assert_eq!((status, body.as_str()), (200, ""));
    let put = call(&endpoint, "PUT", "/collections/notes", Some(&engine.key)).await;
    assert_eq!(put.0, 200, "{}", put.1);

    // The key is the one kept in the Capsule, user-only, and is not logged.
    let kept = std::fs::read_to_string(engine.layout.key_path()).unwrap();
    assert_eq!(kept.trim(), engine.key);
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&engine.layout.key_path()), 0o600);
        assert_eq!(mode(&engine.layout.data_dir), 0o700);
    }
    engine.stack.shutdown().await;
    let log = std::fs::read_to_string(engine.paths.logs_dir().join("vector.log")).unwrap();
    assert!(log.contains("spawned vector"), "{log}");
    assert!(!log.contains(&engine.key), "the key is in the log");
    let lines = engine.vector().last_logs().join("\n");
    assert!(!lines.contains(&engine.key), "the key is in the log lines");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_comes_back_after_a_crash_with_its_key_and_data() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path()).await;
    engine.stack.ensure_started(vector::NAME).await.unwrap();
    let endpoint = engine.endpoint().await;
    let key = Some(engine.key.as_str());
    assert_eq!(
        call(&endpoint, "PUT", "/collections/notes", key).await.0,
        200
    );

    let pid = engine.vector().pid().await.unwrap();
    let mut states = engine.vector().subscribe();
    // SAFETY: the stand-in this test's own supervisor started.
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    let back = async {
        while engine.vector().restart_total() == 0
            || engine.vector().state() != ServiceState::Healthy
        {
            states.changed().await.unwrap();
        }
    };
    tokio::time::timeout(WAIT, back)
        .await
        .expect("restarted and healthy again");
    let new = engine.vector().pid().await.unwrap();
    assert_ne!(new, pid);
    assert!(alive(new));
    let row = engine.registry.get(vector::NAME).unwrap().unwrap();
    assert_eq!(row.restart_count, 1);
    assert_eq!(row.state, "healthy");

    // The same place, the same key, and what was stored.
    assert_eq!(engine.endpoint().await, endpoint);
    let (status, body) = call(&endpoint, "GET", "/collections", key).await;
    assert_eq!((status, body.as_str()), (200, "notes"));
    let refused = call(&endpoint, "GET", "/collections", Some(&wrong(&engine.key))).await;
    assert_eq!(refused.0, 401);
    engine.stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_starts_again_after_a_stop_and_under_the_next_engine() {
    let dir = tempfile::tempdir().unwrap();
    let first = engine(dir.path()).await;
    first.stack.ensure_started(vector::NAME).await.unwrap();
    let key = Some(first.key.as_str());
    let endpoint = first.endpoint().await;
    assert_eq!(
        call(&endpoint, "PUT", "/collections/notes", key).await.0,
        200
    );
    let pid = first.vector().pid().await.unwrap();

    // Stopped, then used again in the same engine.
    first.vector().stop().await;
    assert_eq!(first.vector().state(), ServiceState::Stopped);
    assert!(!alive(pid));
    first.stack.ensure_started(vector::NAME).await.unwrap();
    assert_ne!(first.vector().pid().await, Some(pid));
    let endpoint = first.endpoint().await;
    let (status, body) = call(&endpoint, "GET", "/collections", key).await;
    assert_eq!((status, body.as_str()), (200, "notes"));
    assert_eq!(first.vector().restart_total(), 0, "a stop is not a crash");
    first.stack.shutdown().await;

    // The next engine on the same Capsule: the same key opens the same data.
    let second = engine(dir.path()).await;
    assert_eq!(second.key, first.key);
    second.stack.ensure_started(vector::NAME).await.unwrap();
    let endpoint = second.endpoint().await;
    let (status, body) = call(&endpoint, "GET", "/collections", key).await;
    assert_eq!((status, body.as_str()), (200, "notes"));
    second.stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_stops_cleanly_on_the_termination_signal() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path()).await;
    engine.stack.ensure_started(vector::NAME).await.unwrap();
    let endpoint = engine.endpoint().await;
    let pid = engine.vector().pid().await.unwrap();
    let pid_file = engine.paths.run_dir().join("vector.pid");
    assert_eq!(
        std::fs::read_to_string(&pid_file).unwrap().trim(),
        pid.to_string()
    );
    let stopped = engine.layout.data_dir.join("storage/stopped");
    assert!(!stopped.exists());

    // What Quit runs.
    engine.stack.shutdown().await;
    assert_eq!(engine.vector().state(), ServiceState::Stopped);
    assert_eq!(engine.vector().pid().await, None);
    assert!(!alive(pid), "the program is still running");
    // It ended on its own at the signal: a kill would have left no note.
    assert_eq!(std::fs::read_to_string(&stopped).unwrap(), "clean\n");
    assert!(endpoint.connect().await.is_err(), "still listening");
    assert!(!pid_file.exists(), "nothing is left for the next engine");
    assert_eq!(
        engine.registry.get(vector::NAME).unwrap().unwrap().state,
        "stopped"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_its_program_the_first_use_fails_and_the_engine_carries_on() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path()).await;
    std::fs::remove_file(&engine.layout.program).unwrap();
    engine.stack.start_tier_0_1().await.unwrap();
    let outcome = engine.stack.ensure_started(vector::NAME).await;
    assert!(
        matches!(outcome, Err(LazyError::Failed { .. })),
        "{outcome:?}"
    );
    assert_eq!(engine.vector().pid().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_or_key_that_cannot_be_made_registers_nothing_and_is_not_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path().join("capsule"));
    paths.create_dirs().unwrap();
    let layout = VectorLayout {
        program: stand_in(dir.path()),
        data_dir: paths.service_dir(vector::NAME),
    };
    // A file where its folder belongs.
    std::fs::create_dir_all(layout.data_dir.parent().unwrap()).unwrap();
    std::fs::write(&layout.data_dir, "in the way").unwrap();
    let mut stack = Stack::new(None);
    let made = vector::register(&mut stack, &layout, Profile::Low, &paths).await;
    assert!(made.service.is_err());
    assert!(stack.get(vector::NAME).is_none());
    // The engine's start goes on; a use is refused, plainly.
    stack.start_tier_0_1().await.unwrap();
    let outcome = stack.ensure_started(vector::NAME).await;
    assert_eq!(outcome, Err(LazyError::Unknown(vector::NAME.to_string())));
    stack.shutdown().await;
}

/// The stand-in program. Does nothing unless run by the script above.
#[tokio::test]
#[ignore = "the stand-in vector database, run by the tests above"]
async fn stand_in_vector_database() {
    let Some(config) = std::env::var_os(STAND_IN) else {
        return;
    };
    let text = std::fs::read_to_string(config).unwrap();
    let setting = |name: &str| {
        let prefix = format!("{name}: ");
        let line = text.lines().find_map(|l| l.trim().strip_prefix(&prefix));
        line.unwrap_or_default().trim_matches('"').to_string()
    };
    let key = setting("api_key");
    // What the engine must always ask for.
    if setting("host") != "127.0.0.1"
        || setting("grpc_port") != "null"
        || setting("telemetry_disabled") != "true"
        || key.is_empty()
    {
        eprintln!("refusing this config:\n{text}");
        std::process::exit(2);
    }
    let storage = PathBuf::from(setting("storage_path"));
    let collections = storage.join("collections");
    std::fs::create_dir_all(&collections).unwrap();
    let _ = std::fs::remove_file(storage.join("stopped"));
    let mut terminate =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    let port: u16 = setting("http_port").parse().unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    loop {
        tokio::select! {
            _ = terminate.recv() => {
                std::fs::write(storage.join("stopped"), "clean\n").unwrap();
                std::process::exit(0);
            }
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    tokio::spawn(answer(stream, key.clone(), collections.clone()));
                }
            }
        }
    }
}

/// One request of the stand-in's.
async fn answer(mut stream: tokio::net::TcpStream, key: String, collections: PathBuf) {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
        match stream.read(&mut chunk).await {
            Ok(n) if n > 0 => head.extend_from_slice(&chunk[..n]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&head).to_string();
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, path) = (
        first.next().unwrap_or_default(),
        first.next().unwrap_or_default(),
    );
    let given = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("api-key").then(|| value.trim())
    });
    let (status, body) = match (method, path) {
        ("GET", "/readyz") => (200, "all shards are ready".to_string()),
        _ if given != Some(key.as_str()) => (
            401,
            "Must provide an API key or an Authorization bearer token".to_string(),
        ),
        ("GET", "/collections") => {
            let mut names: Vec<String> = std::fs::read_dir(&collections)
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect();
            names.sort();
            (200, names.join("\n"))
        }
        ("PUT", path) => match path.strip_prefix("/collections/") {
            Some(name) if !name.is_empty() && !name.contains(['/', '.']) => {
                std::fs::write(collections.join(name), "").unwrap();
                (200, "ok".to_string())
            }
            _ => (404, "Not found".to_string()),
        },
        _ => (404, "Not found".to_string()),
    };
    let reply = format!(
        "HTTP/1.1 {status} -\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}
