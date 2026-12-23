// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Chats outlive the engine's own program (`whole_engine`). One Capsule,
//! three engines: the first is asked to stop, the second is killed outright
//! in the middle of a reply. After each, an app finds its chats under the
//! token it had, with their titles, their archived state and their model,
//! every event of their history as it was, and the next message goes to the
//! model with the conversation before it.

#![cfg(unix)]

mod whole_engine;

use isonomic_client::{Agents, SessionUpdate};
use isonomic_proto::agents::{CreateSession, SessionId, SessionSummary};
use serde_json::Value;
use whole_engine::{until_turn_end, Engine, WAIT};

const REPLY: &str = "One, two, three.";

fn main() {
    whole_engine::main(
        "chats_are_kept_when_the_engine_stops_and_when_it_is_killed",
        chats_are_kept_when_the_engine_stops_and_when_it_is_killed(),
    );
}

/// Create a chat, named or not and on a model of its own or the preset's,
/// and hold one whole turn in it.
async fn chat(agents: &Agents, title: &str, model: Option<&str>, prompt: &str) -> SessionId {
    let created = agents.create_with(CreateSession {
        preset: "chat".into(),
        title: Some(title.into()),
        location_opt_in: false,
        model: model.map(str::to_string),
        ..CreateSession::new("chat")
    });
    let session = created.await.unwrap();
    turn(agents, &session, prompt).await;
    session
}

/// Send `prompt` and wait for the whole reply.
async fn turn(agents: &Agents, session: &SessionId, prompt: &str) {
    let from = summary(agents, session).await.last_seq;
    let mut stream = agents.subscribe(session, from).await.unwrap();
    agents.send_text(session, prompt).await.unwrap();
    let (text, ended) = until_turn_end(&mut stream, async || {}).await;
    assert_eq!(ended["stop"], "done", "{ended}");
    assert_eq!(text, REPLY);
}

async fn summary(agents: &Agents, session: &SessionId) -> SessionSummary {
    agents.open(session).await.unwrap().summary
}

/// What the app's list shows of each chat, by id.
async fn listed(agents: &Agents) -> Vec<(SessionId, Option<String>, bool, Option<String>, u64)> {
    let (items, next) = agents.list(Default::default()).await.unwrap();
    assert!(next.is_none(), "one page holds every chat");
    let mut all: Vec<_> = items
        .into_iter()
        .map(|s| (s.id, s.title, s.archived, s.model, s.created_at))
        .collect();
    all.sort();
    all
}

/// Every event of `session` so far.
async fn history(agents: &Agents, session: &SessionId) -> Vec<Value> {
    let last = summary(agents, session).await.last_seq;
    let mut stream = agents.subscribe(session, 0).await.unwrap();
    let mut events = Vec::new();
    loop {
        let next = tokio::time::timeout(WAIT, stream.next()).await;
        if let SessionUpdate::Event(e) = next.expect("no event in time").expect("stream ended") {
            events.push(serde_json::to_value(&*e).unwrap());
            if e.seq >= last {
                return events;
            }
        }
    }
}

/// The words of the last chat request's messages, by role.
fn last_asked(root: &std::path::Path) -> Vec<(String, String)> {
    let asked = whole_engine::asked(root);
    let messages = asked.last().unwrap()["messages"].as_array().unwrap();
    let word = |v: &Value| v.as_str().unwrap_or_default().to_string();
    (messages.iter())
        .filter(|m| m["role"] != "system")
        .map(|m| (word(&m["role"]), word(&m["content"])))
        .collect()
}

async fn chats_are_kept_when_the_engine_stops_and_when_it_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    whole_engine::bundle(root);
    whole_engine::script(root, r#"{"reply":"One, two, three."}"#);
    whole_engine::write_catalogue(root).await;

    // The first engine: two chats, one renamed, one archived. It is asked
    // to stop.
    let (engine, shell) = Engine::start(root).await;
    whole_engine::install_model(&shell).await;
    let token = shell.grant(whole_engine::chat_manifest()).await.unwrap();
    let agents = shell.scoped(token.clone()).agents();
    let trip = chat(&agents, "Untitled", None, "Plan a trip").await;
    agents.rename(&trip, "The trip").await.unwrap();
    let old = chat(&agents, "Old notes", Some("tiny"), "Sort my notes").await;
    agents.archive(&old, true).await.unwrap();
    let before = listed(&agents).await;
    let trip_events = history(&agents, &trip).await;
    let old_events = history(&agents, &old).await;
    engine.stop(&shell).await;

    // The second engine, under the token the app had. It is killed while a
    // reply is being written.
    whole_engine::script(root, r#"{"reply":"One, two, three.","hold_after":1}"#);
    let (engine, shell) = Engine::start(root).await;
    let agents = shell.scoped(token.clone()).agents();
    assert_eq!(listed(&agents).await, before);
    assert_eq!(history(&agents, &trip).await, trip_events);
    assert_eq!(history(&agents, &old).await, old_events);
    let from = summary(&agents, &trip).await.last_seq;
    let mut stream = agents.subscribe(&trip, from).await.unwrap();
    agents.send_text(&trip, "Make it longer").await.unwrap();
    loop {
        let next = tokio::time::timeout(WAIT, stream.next()).await;
        if let SessionUpdate::Delta(_) = next.expect("no reply began").expect("stream ended") {
            break;
        }
    }
    drop(engine);

    // The third engine: nothing said before is lost, the reply that was cut
    // off is ended, and the chat goes on from there.
    whole_engine::script(root, r#"{"reply":"One, two, three."}"#);
    let (engine, shell) = Engine::start(root).await;
    let agents = shell.scoped(token).agents();
    assert_eq!(listed(&agents).await, before);
    assert_eq!(history(&agents, &old).await, old_events);
    let events = history(&agents, &trip).await;
    assert_eq!(events[..trip_events.len()], trip_events[..]);
    let since = &events[trip_events.len()..];
    assert!(
        since
            .iter()
            .any(|e| e.to_string().contains("Make it longer")),
        "the message sent before the kill: {since:?}"
    );
    let ended = since.iter().rfind(|e| e["type"] == "turn.end");
    let ended = ended.expect("the cut-off turn is ended");
    assert_ne!(ended["stop"], "done", "{ended}");

    turn(&agents, &trip, "Shorter again").await;
    let asked = last_asked(root);
    for (role, words) in [
        ("user", "Plan a trip"),
        ("assistant", REPLY),
        ("user", "Make it longer"),
        ("user", "Shorter again"),
    ] {
        assert!(
            asked.iter().any(|(r, w)| r == role && w.contains(words)),
            "no {role} {words:?} in {asked:?}"
        );
    }
    drop(engine);
}
