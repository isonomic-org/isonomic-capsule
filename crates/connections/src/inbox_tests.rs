// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the inbox makes of each message a server sends on its own.

use super::*;

/// Answers every question with what it was made with, and keeps each.
struct Answers(Answer, std::sync::Mutex<Vec<Elicit>>);

impl Elicitation for Answers {
    fn ask(&self, request: Elicit) -> BoxFuture<'static, Answer> {
        self.1.lock().unwrap().push(request);
        let answer = self.0.clone();
        Box::pin(async move { answer })
    }
}

fn peer(elicitation: Option<Arc<dyn Elicitation>>) -> Peer {
    Peer {
        connection: "c1".into(),
        name: "Notes".into(),
        elicitation,
    }
}

#[tokio::test]
async fn notices_become_events_and_others_are_dropped() {
    let (inbox, mut events) = Inbox::new(peer(None));
    for message in [
        json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}),
        json!({"jsonrpc": "2.0", "method": "notifications/resources/list_changed"}),
        json!({"jsonrpc": "2.0", "method": "notifications/resources/updated",
               "params": {"uri": "file:///a.txt"}}),
        // No address: nothing to say.
        json!({"jsonrpc": "2.0", "method": "notifications/resources/updated", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}}),
    ] {
        assert!(inbox.receive(&message).is_none(), "{message}");
    }
    drop(inbox);
    let mut seen = Vec::new();
    while let Some(event) = events.recv().await {
        seen.push(event);
    }
    assert_eq!(
        seen,
        [
            ServerEvent::ToolsChanged,
            ServerEvent::ResourcesChanged,
            ServerEvent::ResourceUpdated {
                uri: "file:///a.txt".into()
            },
        ]
    );
}

#[tokio::test]
async fn a_ping_is_answered_and_an_unknown_request_refused() {
    let (inbox, _events) = Inbox::new(peer(None));
    let ping = inbox
        .receive(&json!({"jsonrpc": "2.0", "id": 7, "method": "ping"}))
        .unwrap()
        .await;
    assert_eq!(ping, json!({"jsonrpc": "2.0", "id": 7, "result": {}}));
    let other = inbox
        .receive(&json!({"jsonrpc": "2.0", "id": "x", "method": "sampling/createMessage"}))
        .unwrap()
        .await;
    assert_eq!(other["id"], "x");
    assert_eq!(other["error"]["code"], -32601);
}

#[tokio::test]
async fn without_someone_to_ask_no_question_is_declared_or_taken() {
    let none = peer(None);
    assert_eq!(none.capabilities(), json!({}));
    let (inbox, _events) = Inbox::new(none);
    let asked = json!({"jsonrpc": "2.0", "id": 3, "method": "elicitation/create",
                       "params": {"message": "Which folder?", "requestedSchema": {}}});
    let answer = inbox.receive(&asked).unwrap().await;
    assert_eq!(answer["error"]["code"], -32601);
}

#[tokio::test]
async fn a_question_is_put_to_the_person_and_their_answer_sent_back() {
    let mut content = Map::new();
    content.insert("folder".into(), json!("Projects"));
    let answers = Arc::new(Answers(Answer::Accept(content), Default::default()));
    let with = peer(Some(Arc::clone(&answers) as Arc<dyn Elicitation>));
    assert_eq!(with.capabilities(), json!({"elicitation": {"form": {}}}));
    let (inbox, _events) = Inbox::new(with);
    let schema = json!({"type": "object", "properties": {"folder": {"type": "string"}}});
    let asked = json!({"jsonrpc": "2.0", "id": 3, "method": "elicitation/create",
                       "params": {"message": "Which folder?", "requestedSchema": schema}});
    let answer = inbox.receive(&asked).unwrap().await;
    assert_eq!(
        answer,
        json!({"jsonrpc": "2.0", "id": 3,
               "result": {"action": "accept", "content": {"folder": "Projects"}}})
    );
    let asked = answers.1.lock().unwrap().clone();
    assert_eq!(
        asked,
        [Elicit {
            connection: "c1".into(),
            name: "Notes".into(),
            message: "Which folder?".into(),
            schema,
        }]
    );
}

#[tokio::test]
async fn declined_and_dismissed_questions_say_so_and_other_kinds_are_declined_unasked() {
    for (given, action) in [(Answer::Decline, "decline"), (Answer::Cancel, "cancel")] {
        let answers = Arc::new(Answers(given, Default::default()));
        let (inbox, _events) = Inbox::new(peer(Some(answers as Arc<dyn Elicitation>)));
        let asked = json!({"id": 1, "method": "elicitation/create",
                           "params": {"message": "Sure?"}});
        let answer = inbox.receive(&asked).unwrap().await;
        assert_eq!(answer["result"], json!({"action": action}));
    }
    let answers = Arc::new(Answers(Answer::Cancel, Default::default()));
    let (inbox, _events) = Inbox::new(peer(Some(Arc::clone(&answers) as Arc<dyn Elicitation>)));
    let asked = json!({"id": 2, "method": "elicitation/create",
                       "params": {"mode": "url", "message": "Open this.",
                                  "url": "https://notes.example/connect"}});
    let answer = inbox.receive(&asked).unwrap().await;
    assert_eq!(answer["result"], json!({"action": "decline"}));
    assert!(answers.1.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_transport_without_an_inbox_answers_a_ping_only() {
    let ping = route(None, &json!({"id": 1, "method": "ping"}))
        .unwrap()
        .await;
    assert_eq!(ping["result"], json!({}));
    assert!(route(None, &json!({"method": "notifications/tools/list_changed"})).is_none());
}
