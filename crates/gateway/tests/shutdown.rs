// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The gateway's shutdown stops its workers for good: the one that runs
//! is ended, and a `models.stream` on a connection that is still open
//! starts none. Over a real socket, against a scripted model server and a
//! stand-in worker program that records each start.

mod support;

use std::time::Duration;

use isonomic_client::ClientError;
use isonomic_proto::models::StopReason;
use isonomic_proto::ErrorCode;
use support::{engine, hello, worker_pids};
use test_support::model_server::{ScriptedModelServer, HELLO, WORLD_AND_FINISH};

/// Whether process `pid` exists.
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 sends nothing; it only asks whether `pid` exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_stops_the_running_worker_and_no_later_stream_starts_one() {
    let dir = tempfile::tempdir().unwrap();
    let whole = format!("{HELLO}{WORLD_AND_FINISH}");
    let server = ScriptedModelServer::start(&[&whole]);
    let (shell, gateway) = engine(dir.path(), server.port()).await;

    // A whole reply: the worker runs.
    let mut stream = shell.models().stream(hello()).await.unwrap();
    let mut stops = Vec::new();
    while let Some(chunk) = stream.next().await {
        stops.extend(chunk.unwrap().stop);
    }
    assert_eq!(stops, [StopReason::End]);
    // The model server answers on its own, so the reply can end before
    // the stand-in worker's program has written its process id: wait for
    // it (an upper bound only; the line decides).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while worker_pids(dir.path()).is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the worker never started"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let started = worker_pids(dir.path());
    assert_eq!(started.len(), 1, "{started:?}");
    assert!(alive(started[0]));

    gateway.shutdown().await;
    assert!(!alive(started[0]), "the worker outlived the shutdown");

    // The connection is still open and still served, but no stream gets a
    // worker any more.
    for _ in 0..2 {
        match shell.models().stream(hello()).await {
            Err(ClientError::Engine(error)) => {
                assert_eq!(error.code, ErrorCode::ModelUnavailable, "{}", error.message)
            }
            Err(other) => panic!("the open connection was not answered: {other:?}"),
            Ok(_) => panic!("a stream was opened after the shutdown"),
        }
    }
    assert!(
        shell.models().list().await.is_ok(),
        "the rest still answers"
    );
    assert_eq!(worker_pids(dir.path()), started, "a worker was started");
    assert_eq!(server.chats(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_whose_worker_is_starting_at_shutdown_is_refused_and_leaves_none_running() {
    let dir = tempfile::tempdir().unwrap();
    // The model server takes connections and answers none yet, so the
    // worker's start does not settle.
    let loading = ScriptedModelServer::waiting();
    let (shell, gateway) = engine(dir.path(), loading.port()).await;

    let stream = {
        let shell = shell.clone();
        tokio::spawn(async move { shell.models().stream(hello()).await.map(|_| ()) })
    };
    // The call has its worker, and the worker's program runs.
    while worker_pids(dir.path()).is_empty() {
        assert!(!stream.is_finished(), "the stream ended before its worker");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // The shutdown begins while that start is still going: it waits for
    // the start, which the model server now lets finish.
    let mut shutdown = std::pin::pin!(gateway.shutdown());
    assert!(
        futures_poll(shutdown.as_mut()).is_pending(),
        "the shutdown did not wait for the worker's start"
    );
    let whole = format!("{HELLO}{WORLD_AND_FINISH}");
    let server = loading.answer(&[&whole]);
    shutdown.await;

    match stream.await.unwrap() {
        Err(ClientError::Engine(error)) => {
            assert_eq!(error.code, ErrorCode::ModelUnavailable, "{}", error.message)
        }
        other => panic!("the stream was not refused: {other:?}"),
    }
    let started = worker_pids(dir.path());
    assert_eq!(started.len(), 1, "{started:?}");
    assert!(!alive(started[0]), "the worker outlived the shutdown");
    drop(server);
}

/// Poll `future` once.
fn futures_poll<F: std::future::Future>(
    future: std::pin::Pin<&mut F>,
) -> std::task::Poll<F::Output> {
    future.poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
}
