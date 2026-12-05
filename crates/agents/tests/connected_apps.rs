// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Connected apps in a chat turn, end to end: the engine's connections
//! start a stand-in tool server over standard input and output, the chat
//! session is offered the connected-app tools, the model (scripted) calls
//! `connection_read`, and the server's answer reaches the model as the
//! tool's result. `connection_act` on a tool that changes something waits
//! for the person's approval instead of running. Hermetic: no network.

mod connected;

use std::time::Duration;

use connected::{engine, first_turn, until};

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_turn_reads_through_a_connection_and_asks_before_acting() {
    let e = engine(&["Notes"]).await;
    let notes = &e.servers[0].0;

    let read = serde_json::json!({"connection": notes, "operation": "find_notes",
                                  "input": {"q": "Friday"}});
    e.model.calls(&[("connection_read", &read.to_string())]);
    e.model.text("You have lunch with Ana on Friday.");
    let session = e.chat.agents().create("chat").await.unwrap();
    let mut stream = e.chat.agents().subscribe(&session, 0).await.unwrap();
    e.chat
        .agents()
        .send_text(&session, "What is on Friday?")
        .await
        .unwrap();
    first_turn(&mut stream).await;

    // The tools were offered, and the server's answer reached the model.
    let requests = e.model.requests.lock().unwrap().clone();
    let offered: Vec<_> = requests[0].tools.iter().map(|t| t.name.as_str()).collect();
    for tool in ["connections", "connection_read", "connection_act"] {
        assert!(offered.contains(&tool), "{offered:?}");
    }
    let answer = serde_json::to_string(&requests[1].messages).unwrap();
    assert!(answer.contains("Lunch with Ana on Friday"), "{answer}");

    // Acting asks first: nothing is sent while the approval waits.
    let act = serde_json::json!({"connection": notes, "operation": "send_note",
                                 "input": {"to": "Ana"}});
    e.model.calls(&[("connection_act", &act.to_string())]);
    e.chat
        .agents()
        .send_text(&session, "Tell Ana I'm in.")
        .await
        .unwrap();
    let (seen, _) = until(&mut stream, "approval").await;
    assert!(seen.iter().any(|k| k.starts_with("approval")), "{seen:?}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(e.sent(0), 0, "it ran without asking");
}
