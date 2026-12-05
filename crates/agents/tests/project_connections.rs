// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A project's connections in its conversations, end to end. Two stand-in
//! tool servers are connected; Chat's project attaches one. A session in
//! the project lists and reads only that one, and a read of the other is
//! refused before its server is reached. Acting on the attached one waits
//! for the person's approval and runs once allowed; one detached while
//! its approval waits is not reached even when allowed. A fork stays in
//! the project. Hermetic: no network.

mod connected;

use std::time::Duration;

use connected::{engine, first_turn, until, CHAT};
use isonomic_proto::agents::{DecisionInput, ForkPoint};

#[tokio::test(flavor = "multi_thread")]
async fn a_project_session_reaches_only_its_attached_connections_and_asks_before_acting() {
    let e = engine(&["Notes", "Mail"]).await;
    let (notes, mail) = (e.servers[0].0.clone(), e.servers[1].0.clone());
    e.projects.attach(CHAT, "trip", &notes).unwrap();

    let session = e.chat.agents().create("chat").await.unwrap();
    e.projects
        .join(CHAT, session.as_str(), Some("trip"))
        .unwrap();
    let mut stream = e.chat.agents().subscribe(&session, 0).await.unwrap();

    // One step lists the connections and tries to read the other one.
    let mail_read = serde_json::json!({"connection": mail, "operation": "find_notes",
                                       "input": {}});
    e.model.calls(&[
        ("connections", "{}"),
        ("connection_read", &mail_read.to_string()),
    ]);
    e.model.text("Only your notes are connected here.");
    e.chat
        .agents()
        .send_text(&session, "What can you reach?")
        .await
        .unwrap();
    let turn = first_turn(&mut stream).await;

    let requests = e.model.requests.lock().unwrap().clone();
    let results = serde_json::to_string(&requests[1].messages).unwrap();
    assert!(results.contains(&notes), "{results}");
    assert!(!results.contains("Lunch with Ana"), "{results}");
    assert!(
        results.contains("No connected app has the handle"),
        "{results}"
    );
    // The listing named the attached connection only.
    assert!(
        results.contains(&format!(r#""handle":"{notes}""#)),
        "{results}"
    );
    assert!(
        !results.contains(&format!(r#""handle":"{mail}""#)),
        "{results}"
    );

    // Acting on the attached one asks first, then runs once allowed.
    let act = serde_json::json!({"connection": notes, "operation": "send_note",
                                 "input": {"to": "Ana"}});
    e.model.calls(&[("connection_act", &act.to_string())]);
    e.model.text("Sent.");
    e.chat
        .agents()
        .send_text(&session, "Tell Ana I'm in.")
        .await
        .unwrap();
    until(&mut stream, "approval").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(e.sent(0), 0, "it ran without asking");
    allow(&e, &session).await;
    until(&mut stream, "turn.end").await;
    assert_eq!(e.sent(0), 1);
    assert_eq!(e.sent(1), 0);

    // Detached while the approval waits: allowed, but not reached.
    e.model.calls(&[("connection_act", &act.to_string())]);
    e.model.text("That did not go through.");
    e.chat
        .agents()
        .send_text(&session, "Tell Ana again.")
        .await
        .unwrap();
    until(&mut stream, "approval").await;
    e.projects.detach(CHAT, "trip", &notes).unwrap();
    allow(&e, &session).await;
    until(&mut stream, "turn.end").await;
    assert_eq!(e.sent(0), 1, "a detached connection was reached");
    let requests = e.model.requests.lock().unwrap().clone();
    let last = serde_json::to_string(&requests.last().unwrap().messages).unwrap();
    assert!(last.contains("No connected app has the handle"), "{last}");

    // A fork stays in the project.
    let fork = e
        .chat
        .agents()
        .fork(&session, ForkPoint::AfterTurn(turn), None)
        .await
        .unwrap();
    assert_eq!(
        e.projects.project_of(fork.as_str()),
        Some((CHAT.to_string(), "trip".to_string()))
    );
    // A purge of Chat's sessions leaves the project.
    e.chat.agents().purge(None).await.unwrap();
    assert_eq!(e.projects.project_of(session.as_str()), None);
    assert_eq!(e.projects.project_of(fork.as_str()), None);
}

/// The person allows the one waiting approval, as the window would.
async fn allow(e: &connected::Engine, session: &isonomic_proto::agents::SessionId) {
    let pending = e.chat.agents().approvals(None).await.unwrap();
    let [waiting] = pending.as_slice() else {
        panic!("one approval should wait: {pending:?}");
    };
    let approval = &waiting.request.approval;
    let token = e
        .shell
        .agents()
        .user_action(session, approval, Some(CHAT))
        .await
        .unwrap();
    e.chat
        .agents()
        .decide(session, approval, DecisionInput::Allow, Some(&token))
        .await
        .unwrap();
}
