// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `models.remove` while a stream on the same model comes in: the stream
//! is refused, and no worker is left running once the file is gone. Over
//! a real socket, against a scripted model server and a stand-in worker
//! that, asked to stop, holds on until the test lets it go, so the stream
//! lands inside the removal every time.

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capsule_core::CapsulePaths;
use isonomic_client::{unix_connector, Client, ClientError, Options};
use isonomic_inference_testkit::write_script;
use isonomic_llama::{LlamaSupervisor, ServiceState};
use isonomic_proto::ErrorCode;
use support::{hello, local_gateway, serve, worker_pids};
use test_support::model_server::{ScriptedModelServer, HELLO, WORLD_AND_FINISH};

/// Records each start, as the usual stand-in does; asked to stop, it says
/// so in `<program>.term` and exits once `<program>.go` exists.
const HOLDS_ITS_STOP: &str = r#"#!/bin/sh
echo $$ >> "$0.pids"
trap 'touch "$0.term"; while [ ! -f "$0.go" ]; do sleep 0.01; done; exit 0' TERM
/bin/sleep 3600 &
wait
"#;

/// A whole stream, or the code it was refused with.
async fn streamed(shell: &Client) -> Result<(), ErrorCode> {
    let refused = |e: ClientError| match e {
        ClientError::Engine(e) => e.code,
        other => panic!("{other:?}"),
    };
    let mut stream = shell.models().stream(hello()).await.map_err(refused)?;
    while let Some(chunk) = stream.next().await {
        chunk.map_err(refused)?;
    }
    Ok(())
}

/// Wait for `path` to appear (an upper bound only; the file decides).
async fn appears(path: &Path) {
    test_support::bound::until(&format!("{path:?} to appear"), || path.exists()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_during_a_removal_is_refused_and_starts_no_worker() {
    let dir = tempfile::tempdir().unwrap();
    let whole = format!("{HELLO}{WORLD_AND_FINISH}");
    let server = ScriptedModelServer::start(&[&whole]);
    let port = server.port();
    let made: Arc<Mutex<Vec<Arc<LlamaSupervisor>>>> = Arc::default();
    let record = Arc::clone(&made);
    let gateway = local_gateway(dir.path(), port)
        .with_on_worker(Box::new(move |_, supervisor| {
            record.lock().unwrap().push(Arc::clone(supervisor))
        }))
        .with_configure(Box::new(move |config| {
            config.port = Some(port);
            // The stand-in logs no listening line; the fake server answers for it.
            config.wait_for_listening_line = false;
            config.idle_unload = None;
            config.probe_interval = Duration::from_millis(20);
            config.stop_grace = Duration::from_secs(600);
        }));
    let program = write_script(dir.path(), "stand-in", HOLDS_ITS_STOP);
    let paths = CapsulePaths::new(dir.path());
    let (shell, _gateway) = serve(&paths, Arc::new(gateway));
    // A second window: calls on one connection are answered in turn.
    let other = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    let file = dir.path().join("models").join("small.gguf");

    // The model is warm.
    streamed(&shell).await.unwrap();
    let pids = program.with_extension("pids");
    test_support::bound::until("the worker's whole pid line", || {
        std::fs::read_to_string(&pids).is_ok_and(|s| s.ends_with('\n'))
    })
    .await;

    // The removal stops the worker, which holds on.
    let remove = {
        let shell = shell.clone();
        tokio::spawn(async move { shell.models().remove("chat-small").await })
    };
    appears(&program.with_extension("term")).await;
    assert!(file.exists(), "the file goes only once the worker is gone");

    // A stream now is refused: the model is on its way out.
    assert_eq!(streamed(&other).await, Err(ErrorCode::ModelUnavailable));

    std::fs::write(program.with_extension("go"), "").unwrap();
    test_support::bound::within("the removal to finish", remove)
        .await
        .unwrap()
        .unwrap();
    assert!(!file.exists());
    let made = made.lock().unwrap();
    assert_eq!(made.len(), 1, "a second worker was made");
    assert_eq!(made[0].state(), ServiceState::Stopped);
    assert_eq!(worker_pids(dir.path()).len(), 1, "a second worker started");
}
