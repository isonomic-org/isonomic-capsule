// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! After a stop, the next reply waits on the model server's own slot list
//! until no slot is working, then goes; it never waits past the limit.
//! A local stand-in answers `GET /slots`, checking the launch's key. The
//! wait is measured on a manual clock that only the stand-in moves, so no
//! outcome here depends on how fast the machine is.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use capsule_core::{Clock, ManualClock};
use gateway::slots::{wait_idle, wait_idle_by, SlotWait, LIMIT};
use isonomic_llama::Endpoint;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A server whose slot 0 is working for the first `busy` asks. Each ask
/// moves `clock` on by `step` before it is answered.
async fn server(busy: usize) -> (Endpoint, Arc<AtomicUsize>) {
    server_on(busy, Arc::new(ManualClock::at(0)), 0).await
}

async fn server_on(
    busy: usize,
    clock: Arc<ManualClock>,
    step: i64,
) -> (Endpoint, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let count = Arc::clone(&count);
            let clock = Arc::clone(&clock);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                let body = if !head.contains("authorization: bearer launch-key") {
                    return_status(&mut sock, "401 Unauthorized", "{}").await;
                    return;
                } else {
                    let n = count.fetch_add(1, Ordering::SeqCst);
                    clock.advance(step);
                    let working = n < busy;
                    format!(
                        r#"[{{"id":0,"is_processing":{working}}},{{"id":1,"is_processing":false}}]"#
                    )
                };
                return_status(&mut sock, "200 OK", &body).await;
            });
        }
    });
    let endpoint = Endpoint {
        addr: isonomic_llama::WorkerAddress::Tcp(addr),
        api_key: Some("launch-key".into()),
    };
    (endpoint, asked)
}

async fn return_status(sock: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let reply = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(reply.as_bytes()).await;
}

#[tokio::test]
async fn the_reply_waits_until_the_stopped_task_has_ended() {
    let clock = Arc::new(ManualClock::at(1_000));
    let (endpoint, asked) = server_on(3, Arc::clone(&clock), 1).await;
    assert_eq!(
        wait_idle_by(&endpoint, Duration::from_secs(10), clock.as_ref()).await,
        SlotWait::Idle(Duration::from_secs(4)),
        "the wait is told as the clock measured it"
    );
    assert_eq!(
        asked.load(Ordering::SeqCst),
        4,
        "asked until the slot was idle"
    );
}

#[tokio::test]
async fn a_slot_that_stays_busy_is_waited_for_only_up_to_the_limit() {
    // Each ask takes a second on the clock: the third ends at the limit,
    // and the wait goes no further.
    let clock = Arc::new(ManualClock::at(1_000));
    let (endpoint, asked) = server_on(usize::MAX, Arc::clone(&clock), 1).await;
    let limit = Duration::from_secs(3);
    assert_eq!(
        wait_idle_by(&endpoint, limit, clock.as_ref()).await,
        SlotWait::StillBusy
    );
    assert_eq!(asked.load(Ordering::SeqCst), 3, "no ask after the limit");
    assert_eq!(clock.monotonic(), Duration::from_secs(1_003));
}

#[tokio::test]
async fn a_server_with_no_slot_list_is_said_so() {
    let (mut endpoint, _) = server(0).await;
    endpoint.api_key = Some("wrong".into());
    assert!(matches!(
        wait_idle(&endpoint, LIMIT).await,
        SlotWait::Unavailable(_)
    ));
}
