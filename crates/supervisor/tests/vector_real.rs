// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The vector database the engine bundles, run for real: started lazily by
//! the engine's own registration, written to and searched with the key the
//! engine made, killed with SIGKILL, and started again with its data. Not
//! part of the hermetic suite: it needs the bundled program.
//!
//!     ISONOMIC_TEST_VECTOR_BIN=<path to the program> \
//!         cargo test -p supervisor --test vector_real -- --ignored

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use capsule_core::{CapsulePaths, Profile, ServiceState};
use registry::ServiceRegistry;
use supervisor::vector::{self, VectorLayout};
use supervisor::{Endpoint, Stack};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// One HTTP request with a JSON body; the status and the body.
async fn call(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    key: &str,
    body: &str,
) -> (u16, String) {
    let mut stream = endpoint.connect().await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\napi-key: {key}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        endpoint.host_header(),
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    let status = reply.split(' ').nth(1).and_then(|code| code.parse().ok());
    let body = reply.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    (status.unwrap_or(0), body.to_string())
}

async fn started(stack: &Stack) -> Endpoint {
    stack.ensure_started(vector::NAME).await.unwrap();
    let service = stack.get(vector::NAME).unwrap();
    assert_eq!(service.state(), ServiceState::Healthy);
    service.endpoint().await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_VECTOR_BIN"]
async fn the_real_vector_database_keeps_its_points_across_a_kill() {
    let program = PathBuf::from(std::env::var_os("ISONOMIC_TEST_VECTOR_BIN").expect("program"));
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path().join("capsule"));
    paths.create_dirs().unwrap();
    let layout = VectorLayout {
        program,
        data_dir: paths.service_dir(vector::NAME),
    };
    let registry = Arc::new(ServiceRegistry::in_memory().unwrap());
    let mut stack = Stack::new(Some(Arc::clone(&registry)));
    let pace = |service: &mut supervisor::ServiceConfig| {
        service.backoff = |_| Duration::ZERO;
        service.probe_interval = Duration::from_millis(50);
    };
    let made = vector::register_with(&mut stack, &layout, Profile::Low, &paths, pace).await;
    made.service.expect("registered");
    let key = std::fs::read_to_string(layout.key_path()).unwrap();
    let key = key.trim();

    let endpoint = started(&stack).await;
    let (status, body) = call(&endpoint, "GET", "/collections", "wrong", "").await;
    assert_eq!(status, 401, "a wrong key: {body}");

    let collection = r#"{"vectors":{"size":4,"distance":"Cosine"}}"#;
    let (status, body) = call(&endpoint, "PUT", "/collections/notes", key, collection).await;
    assert_eq!(status, 200, "{body}");
    let points: Vec<String> = (0..200)
        .map(|i| {
            let f = i as f32;
            format!(r#"{{"id":{i},"vector":[{f},1.0,{},0.5]}}"#, 200.0 - f)
        })
        .collect();
    let upsert = format!(r#"{{"points":[{}]}}"#, points.join(","));
    let path = "/collections/notes/points?wait=true";
    let (status, body) = call(&endpoint, "PUT", path, key, &upsert).await;
    assert_eq!(status, 200, "{body}");

    // Killed without warning: the supervisor starts it again, and the
    // points written with `wait=true` are still there.
    let pid = stack.get(vector::NAME).unwrap().pid().await.unwrap();
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    let mut endpoint = endpoint;
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let service = stack.get(vector::NAME).unwrap();
        if service.state() == ServiceState::Healthy && service.pid().await != Some(pid) {
            endpoint = service.endpoint().await.unwrap();
            break;
        }
    }
    let count = r#"{"exact":true}"#;
    let (status, body) = call(
        &endpoint,
        "POST",
        "/collections/notes/points/count",
        key,
        count,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains(r#""count":200"#),
        "points lost across a kill: {body}"
    );
    let search = r#"{"vector":[199.0,1.0,1.0,0.5],"limit":1}"#;
    let path = "/collections/notes/points/search";
    let (status, body) = call(&endpoint, "POST", path, key, search).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""id":199"#), "{body}");
    stack.shutdown().await;
}
