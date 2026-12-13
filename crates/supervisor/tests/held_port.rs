// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A service on a loopback port whose port another program already answers
//! on. With `port_held_by_child`, that answer is not taken as the service's:
//! the service stays Starting and no one is handed its address. Without it,
//! the answer counts, as it always did.
//!
//! Hermetic: the other program is a server in this test, the service a
//! stand-in script that holds no port at all. Linux only, where the engine
//! can see who holds a port.

#![cfg(target_os = "linux")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use capsule_core::ServiceState;
use supervisor::{Readiness, ServiceConfig, ServiceError, ServiceSupervisor};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const WAIT: Duration = Duration::from_secs(30);

/// A server that answers every request `200 OK`, counting them.
async fn answering_server() -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            });
        }
    });
    (port, seen)
}

fn service(dir: &std::path::Path, port: u16, held_by_child: bool) -> ServiceConfig {
    let program = dir.join("service");
    // Stays up, listens nowhere.
    test_support::write_executable(&program, "#!/bin/sh\nexec tail -f /dev/null\n");
    let mut config = ServiceConfig::new("vector", program);
    config.port = Some(port);
    config.readiness = Readiness::Http {
        path: "/readyz".to_string(),
    };
    config.start_timeout = Duration::from_secs(3600);
    config.probe_interval = Duration::from_millis(10);
    config.steady_probe_interval = Duration::from_secs(3600);
    config.port_held_by_child = held_by_child;
    config
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_from_another_program_is_not_the_services() {
    let dir = tempfile::tempdir().unwrap();
    let (port, seen) = answering_server().await;
    let supervisor = Arc::new(ServiceSupervisor::new(
        service(dir.path(), port, true),
        None,
    ));
    let start = tokio::spawn({
        let supervisor = Arc::clone(&supervisor);
        async move { supervisor.start().await }
    });
    // Probed and answered, more than once, and still not ready.
    until("probes answered", || seen.load(Ordering::SeqCst) >= 3).await;
    assert_eq!(supervisor.state(), ServiceState::Starting);
    let logs = supervisor.last_logs().join("\n");
    assert!(logs.contains("answers, but not from vector"), "{logs}");
    assert_eq!(
        logs.matches("answers, but not from").count(),
        1,
        "said once"
    );

    supervisor.stop().await;
    let ended = start.await.unwrap();
    assert!(matches!(ended, Err(ServiceError::Stopped(_))), "{ended:?}");
    assert_eq!(supervisor.state(), ServiceState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_does_not_ask_takes_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (port, _) = answering_server().await;
    let supervisor = ServiceSupervisor::new(service(dir.path(), port, false), None);
    supervisor.start().await.unwrap();
    assert_eq!(supervisor.state(), ServiceState::Healthy);
    supervisor.stop().await;
}
