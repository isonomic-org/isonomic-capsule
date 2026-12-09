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
use test_support::bound::within;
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

/// Prompts are sent before, while and after the shutdown runs. Each is
/// either taken, and then its turn is cancelled and its end is in the log
/// when the shutdown returns, or refused: none is taken by a host that
/// has already written its sessions down. The model server holds every
/// reply open, so a turn ends only if the shutdown ends it. The gate that
/// keeps a call in flight and the shutdown apart is tested on its own,
/// step by step, in `stop_gate`.
#[test]
fn a_prompt_racing_the_shutdown_is_refused_or_its_turn_is_ended_and_written() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let server = FakeModelServer::start().await;
        server.hold_stream_after_first_event();
        let (shell, host) = engine_with(dir.path(), server.port(), None).await;
        let chat = shell.scoped(shell.grant(chat_manifest()).await.unwrap());
        let mut sessions = Vec::new();
        for _ in 0..64 {
            sessions.push(chat.agents().create("chat").await.unwrap());
        }

        // Four callers send one prompt after another, each to a session of
        // its own, and the shutdown begins as soon as the first is taken:
        // prompts are in flight around it.
        let (taken, first_taken) = tokio::sync::mpsc::channel::<()>(sessions.len());
        let callers: Vec<_> = sessions
            .chunks(sessions.len() / 4)
            .map(|sessions| {
                let (chat, sessions, taken) = (chat.clone(), sessions.to_vec(), taken.clone());
                tokio::spawn(async move {
                    let mut accepted = Vec::new();
                    for session in &sessions {
                        accepted.push(match chat.agents().send_text(session, "Say hello").await {
                            Ok(_) => taken.send(()).await.is_ok(),
                            Err(ClientError::Engine(error)) => {
                                assert_eq!(error.code, ErrorCode::Internal, "{}", error.message);
                                false
                            }
                            Err(other) => panic!("a prompt was not answered: {other:?}"),
                        });
                    }
                    accepted
                })
            })
            .collect();
        let mut first_taken = first_taken;
        within("a prompt to be taken", first_taken.recv())
            .await
            .expect("no prompt was taken");
        within("the host to shut down", host.shutdown()).await;
        let mut accepted = Vec::new();
        for caller in callers {
            accepted.extend(within("a caller to be answered", caller).await.unwrap());
        }
        assert!(accepted.contains(&true), "no prompt was taken");
        assert!(accepted.contains(&false), "no prompt was refused");

        // What the next engine will find, read now: no turn is still open.
        let paths = capsule_core::CapsulePaths::new(dir.path());
        let store = agents::SqliteSessionStore::open(&paths.registry_db()).unwrap();
        for (session, accepted) in sessions.iter().zip(accepted) {
            let events = harness_log::SessionStore::read(&store, session, 0, 10_000)
                .await
                .unwrap();
            let events: Vec<_> = events
                .iter()
                .map(|e| serde_json::to_value(e).unwrap())
                .collect();
            let of = |kind: &str| events.iter().filter(|e| e["type"] == kind).count();
            let kinds: Vec<_> = events.iter().map(|e| e["type"].to_string()).collect();
            let (starts, ends) = (of("turn.start"), of("turn.end"));
            assert_eq!(starts, usize::from(accepted), "{kinds:?}");
            assert_eq!(ends, starts, "a turn was left open: {kinds:?}");
            for end in events.iter().filter(|e| e["type"] == "turn.end") {
                assert_eq!(end["stop"], "cancelled", "{end}");
            }
        }
        server.release_stream();
    });
}
