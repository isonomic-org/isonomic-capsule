// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The agents host under load: many sessions at once, and replies stopped
//! and sent again over and over, against the fake model server and a
//! stand-in worker program. Every wait is bounded.
//!
//!     cargo test -p agents --test stress
//!
//! The long loops are opt-in (each stop makes the next reply wait about one
//! token gap for the stopped reply's slot, so fifty rounds take a while):
//!
//!     cargo test -p agents --test stress -- --ignored

mod support;

use std::time::Duration;

use harness_core::SessionId;
use isonomic_client::{AppClient, SessionStream, SessionUpdate};
use isonomic_inference_testkit::FakeModelServer;
use test_support::bound::within;

/// Nothing here waits this long for one update unless it is stuck.
const STUCK: Duration = Duration::from_secs(30);
/// A bound on one stopped round per session, the slot wait included. It
/// only catches a round that is stuck; nothing asserts how fast one is.
const ROUND: Duration = Duration::from_secs(10);

/// The next update, failing the test if none comes in time.
async fn next(stream: &mut SessionStream, what: &str) -> SessionUpdate {
    let next = tokio::time::timeout(STUCK, stream.next()).await;
    let update = next.unwrap_or_else(|_| panic!("no update within {STUCK:?}: {what}"));
    let update = update.unwrap_or_else(|| panic!("the stream ended: {what}"));
    if let SessionUpdate::Gap { after, next } = &update {
        panic!("a gap after {after}, before {next}: {what}");
    }
    update
}

fn event(update: &SessionUpdate) -> Option<serde_json::Value> {
    match update {
        SessionUpdate::Event(e) => Some(serde_json::to_value(&**e).unwrap()),
        _ => None,
    }
}

/// Read until the turn ends; its `turn.end` event.
async fn turn_end(stream: &mut SessionStream, what: &str) -> serde_json::Value {
    loop {
        if let Some(value) = event(&next(stream, what).await) {
            if value["type"] == "turn.end" {
                return value;
            }
        }
    }
}

/// Read until the reply's first words stream.
async fn first_words(stream: &mut SessionStream, what: &str) {
    loop {
        match next(stream, what).await {
            SessionUpdate::Delta(_) => return,
            SessionUpdate::Event(e) => {
                let value = serde_json::to_value(&*e).unwrap();
                assert_ne!(value["type"], "turn.end", "ended before any words: {value}");
            }
            other => panic!("unexpected {other:?}: {what}"),
        }
    }
}

/// Every event in the session's log, read from the store, is numbered 1, 2,
/// 3 with no gaps; and a subscriber replaying from the start sees the same.
async fn gap_free(root: &std::path::Path, chat: &AppClient, session: &SessionId) -> usize {
    let paths = capsule_core::CapsulePaths::new(root);
    let store = agents::SqliteSessionStore::open(&paths.registry_db()).unwrap();
    let events = harness_log::SessionStore::read(&store, session, 0, 100_000)
        .await
        .unwrap();
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e.seq, i as u64 + 1, "{session:?}: event {i} out of place");
    }
    let mut replay = chat.agents().subscribe(session, 0).await.unwrap();
    while replay.last_seq() < events.len() as u64 {
        next(&mut replay, "a replay from the start").await;
    }
    assert_eq!(replay.last_seq(), events.len() as u64);
    events.len()
}

const SESSIONS: usize = 24;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_dozen_sessions_at_once_each_end_their_turn_with_a_gap_free_log() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let chat = support::engine(dir.path(), server.port()).await;

    // Created at once, subscribed, then all sent a prompt at once.
    let created: Vec<_> = (0..SESSIONS)
        .map(|_| {
            let chat = chat.clone();
            tokio::spawn(async move {
                let session = chat.agents().create("chat").await.unwrap();
                let stream = chat.agents().subscribe(&session, 0).await.unwrap();
                (session, stream)
            })
        })
        .collect();
    let mut sessions = Vec::new();
    for one in created {
        sessions.push(tokio::time::timeout(STUCK, one).await.unwrap().unwrap());
    }
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(SESSIONS));
    let turns: Vec<_> = sessions
        .into_iter()
        .enumerate()
        .map(|(i, (session, mut stream))| {
            let (chat, barrier) = (chat.clone(), std::sync::Arc::clone(&barrier));
            tokio::spawn(async move {
                barrier.wait().await;
                let prompt = format!("Say hello, session {i}");
                let queued = chat.agents().send_text(&session, &prompt).await.unwrap();
                assert!(!queued, "nothing else ran in session {i}");
                let end = turn_end(&mut stream, "a turn among many").await;
                assert_eq!(end["stop"], "done", "{end}");
                session
            })
        })
        .collect();
    let mut ended = Vec::new();
    for turn in turns {
        ended.push(within("a turn among many", turn).await.unwrap());
    }

    for session in &ended {
        let events = gap_free(dir.path(), &chat, session).await;
        assert!(events >= 4, "{session:?}: only {events} events");
    }
    let listed = chat.agents().list(Default::default()).await.unwrap();
    assert_eq!(listed.0.len(), SESSIONS);
    assert!(server.requests_to("POST /v1/chat/completions").len() >= SESSIONS);
}

/// One round on each of `sessions`, in step: every reply is held after its
/// first words, stopped there, and each turn ends cancelled; then the held
/// replies are let go. The time limit only catches a stuck round.
async fn stopped_round(
    server: &FakeModelServer,
    chat: &AppClient,
    sessions: &mut [(SessionId, SessionStream)],
    round: usize,
) {
    server.hold_stream_after_first_event();
    let limit = ROUND * sessions.len() as u32;
    let rounds: Vec<_> = sessions
        .iter_mut()
        .map(|(session, stream)| async move {
            let what = format!("round {round}");
            let queued = chat.agents().send_text(session, "Count to ten").await;
            assert!(!queued.unwrap(), "{what}: the last turn was still running");
            first_words(stream, &what).await;
            chat.agents().cancel(session).await.unwrap();
            let end = turn_end(stream, &what).await;
            assert_eq!(end["stop"], "cancelled", "{what}: {end}");
        })
        .collect();
    tokio::time::timeout(limit, join_all(rounds))
        .await
        .unwrap_or_else(|_| panic!("round {round} did not settle"));
    server.release_stream();
}

async fn join_all<F: std::future::Future<Output = ()>>(all: Vec<F>) {
    let mut all: Vec<_> = all.into_iter().map(Box::pin).collect();
    std::future::poll_fn(|cx| {
        all.retain_mut(|f| f.as_mut().poll(cx).is_pending());
        if all.is_empty() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await
}

/// Stop and send again `rounds` times on each of `count` sessions, then
/// one last prompt on each that runs to its end; the logs stay gap-free.
async fn stop_and_send_again(count: usize, rounds: usize) {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let chat = support::engine(dir.path(), server.port()).await;
    let mut sessions = Vec::new();
    for _ in 0..count {
        let session = chat.agents().create("chat").await.unwrap();
        let stream = chat.agents().subscribe(&session, 0).await.unwrap();
        sessions.push((session, stream));
    }

    for round in 0..rounds {
        stopped_round(&server, &chat, &mut sessions, round).await;
    }

    let last: Vec<_> = sessions
        .iter_mut()
        .map(|(session, stream)| {
            let chat = &chat;
            async move {
                chat.agents().send_text(session, "Say hello").await.unwrap();
                let end = turn_end(stream, "the last prompt").await;
                assert_eq!(end["stop"], "done", "{end}");
            }
        })
        .collect();
    tokio::time::timeout(ROUND, join_all(last))
        .await
        .expect("the last prompts end");

    for (session, _) in &sessions {
        let events = gap_free(dir.path(), &chat, session).await;
        assert!(events > rounds * 3, "{session:?}: only {events} events");
    }
    let replies = server.requests_to("POST /v1/chat/completions").len();
    assert!(replies > count * rounds, "{replies} replies asked for");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reply_stopped_and_sent_again_a_few_times_settles_each_time() {
    stop_and_send_again(1, 6).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replies_stopped_in_several_sessions_at_once_settle_each_time() {
    stop_and_send_again(4, 4).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "slow: fifty stops, each followed by a wait for the stopped reply's slot"]
async fn fifty_stops_and_sends_on_one_session_settle_each_time() {
    stop_and_send_again(1, 50).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "slow: fifty stops in each of six sessions"]
async fn fifty_stops_and_sends_in_six_sessions_at_once_settle_each_time() {
    stop_and_send_again(6, 50).await;
}
