// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine is asked to stop mid-turn: the host's shutdown cancels the
//! turn and writes its events down, so the next engine on the same Capsule
//! finds the turn ended in order, with what was written of the reply, and
//! has nothing to seal. The model server is the inference testkit's fake,
//! outliving both engines.

mod support;

use std::time::Duration;

use isonomic_client::{ClientError, SessionUpdate};
use isonomic_inference_testkit::FakeModelServer;
use isonomic_proto::agents::SessionId;
use isonomic_proto::ErrorCode;
use support::{chat_manifest, engine, engine_with};
use tokio::runtime::Runtime;

#[test]
fn a_turn_in_flight_at_shutdown_is_ended_and_written_not_lost() {
    let dir = tempfile::tempdir().unwrap();
    let models = Runtime::new().unwrap();
    let server = models.block_on(FakeModelServer::start());
    let port = server.port();
    server.hold_stream_after_first_event();

    // The first engine streams the start of a reply, then is shut down.
    let first = Runtime::new().unwrap();
    let (session, ended_live): (SessionId, serde_json::Value) = first.block_on(async {
        let (shell, host) = engine_with(dir.path(), port, None).await;
        let chat = shell.scoped(shell.grant(chat_manifest()).await.unwrap());
        let session = chat.agents().create("chat").await.unwrap();
        let mut stream = chat.agents().subscribe(&session, 0).await.unwrap();
        chat.agents()
            .send_text(&session, "Say hello")
            .await
            .unwrap();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(10), stream.next()).await;
            if let SessionUpdate::Delta(_) = next.expect("no reply began").expect("stream ended") {
                break;
            }
        }

        host.shutdown().await;

        // The open connection hears how the turn ended.
        let ended = loop {
            let next = tokio::time::timeout(Duration::from_secs(10), stream.next()).await;
            let Some(SessionUpdate::Event(event)) = next.expect("no turn end") else {
                continue;
            };
            let value = serde_json::to_value(&*event).unwrap();
            if value["type"] == "turn.end" {
                break value;
            }
        };
        // And nothing new is taken that the shutdown would not write down.
        match chat.agents().send_text(&session, "One more").await {
            Err(ClientError::Engine(error)) => assert_eq!(error.code, ErrorCode::Internal),
            other => panic!("a prompt was accepted after shutdown: {other:?}"),
        }
        (session, ended)
    });
    drop(first);
    server.release_stream();
    assert_eq!(ended_live["stop"], "cancelled", "{ended_live}");

    // The next engine opens the same Capsule: the log already holds the
    // turn's end, exactly as the first engine's subscriber saw it.
    let second = Runtime::new().unwrap();
    second.block_on(async {
        let chat = engine(dir.path(), port).await;
        let mut stream = chat.agents().subscribe(&session, 0).await.unwrap();
        let mut ends = Vec::new();
        let mut kinds = Vec::new();
        // Read the replay, then one whole further turn.
        chat.agents()
            .send_text(&session, "Say hello again")
            .await
            .unwrap();
        while ends.len() < 2 {
            let next = tokio::time::timeout(Duration::from_secs(10), stream.next()).await;
            let Some(SessionUpdate::Event(event)) = next.expect("no update within 10 s") else {
                continue;
            };
            let value = serde_json::to_value(&*event).unwrap();
            kinds.push(value["type"].as_str().unwrap_or("").to_string());
            if value["type"] == "turn.end" {
                ends.push(value);
            }
        }
        assert_eq!(ends[0], ended_live, "the stored end is the one sent live");
        assert_eq!(ends[1]["stop"], "done", "{} after {kinds:?}", ends[1]);
    });
    drop(second);
    drop(models);
}
