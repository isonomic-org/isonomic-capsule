// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a small title model sends back becomes a chat title only once it
//! is cleaned: its turn header and thinking go, and one line is left. A
//! reply that is all thinking, or empty, gives the chat its quick title
//! from the first prompt instead. Either way the session's summary
//! carries the title by the time the `title` event arrives. Against a
//! scripted model server: the turn's reply first, then the title's.

mod support;

use std::time::Duration;

use isonomic_client::{AppClient, SessionStream, SessionUpdate};
use isonomic_proto::agents::schema::{Event, TitleSource};
use isonomic_proto::agents::ListSessions;
use test_support::model_server::ScriptedModelServer;

/// Short enough that its quick title is the whole of it.
const PROMPT: &str = "Plan three days in Lisbon";

/// A reply whose text is `content`, ending for `finish`.
fn reply(content: &str, finish: &str) -> String {
    let mut out = String::new();
    if !content.is_empty() {
        let delta = serde_json::json!({"choices": [{"delta": {"content": content},
                                                    "finish_reason": null}]});
        out += &format!("data: {delta}\n\n");
    }
    let end = serde_json::json!({"choices": [{"delta": {}, "finish_reason": finish}]});
    out + &format!("data: {end}\n\ndata: [DONE]\n\n")
}

/// A reply with only reasoning, as a server that splits thinking out
/// sends it, and no text.
fn reasoning_only(reasoning: &str) -> String {
    let delta = serde_json::json!({"choices": [{"delta": {"reasoning_content": reasoning},
                                                "finish_reason": null}]});
    format!("data: {delta}\n\n") + &reply("", "stop")
}

async fn until_title(stream: &mut SessionStream) -> (String, TitleSource) {
    loop {
        let next = tokio::time::timeout(Duration::from_secs(30), stream.next()).await;
        let update = next.expect("no title in time").expect("stream ended");
        if let SessionUpdate::Event(e) = update {
            if let Event::Title(t) = &e.event {
                return (t.title.clone(), t.source.clone());
            }
        }
    }
}

/// The title the chat gets when the title model answers `title_reply`,
/// and its source; checked against the session's summary, read as soon
/// as the event is in.
async fn titled(title_reply: &str) -> (String, TitleSource) {
    let dir = tempfile::tempdir().unwrap();
    let turn = reply("Day one: Alfama.", "stop");
    let server = ScriptedModelServer::start(&[&turn, title_reply]);
    let chat: AppClient = support::engine(dir.path(), server.port()).await;
    let session = chat.agents().create("chat").await.unwrap();
    let mut stream = chat.agents().subscribe(&session, 0).await.unwrap();
    chat.agents().send_text(&session, PROMPT).await.unwrap();
    let (title, source) = until_title(&mut stream).await;
    let (items, _) = chat.agents().list(ListSessions::default()).await.unwrap();
    let summary = items.iter().find(|s| s.id == session).expect("listed");
    assert_eq!(summary.title.as_deref(), Some(title.as_str()));
    assert_eq!(server.chats(), 2, "the title was not asked of the model");
    (title, source)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_header_and_closed_thinking_are_cleaned_from_the_models_title() {
    let raw =
        "assistant\n<think>\nThinking Process:\n\n1. Analyze\n</think>\n\nThree days in Lisbon\n";
    let (title, source) = titled(&reply(raw, "stop")).await;
    assert_eq!(title, "Three days in Lisbon");
    assert_eq!(source, TitleSource::Model);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_cut_off_while_thinking_gives_the_quick_title() {
    let raw = "assistant\n<think>\nThinking Process:\n\n1.  **Analyze the Request:**\n    *   Task: Write a short title for the conversation.";
    let (title, source) = titled(&reply(raw, "length")).await;
    assert_eq!(source, TitleSource::Heuristic, "{title}");
    assert_eq!(
        title, PROMPT,
        "the quick title is the prompt's opening words"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_reply_gives_the_quick_title() {
    let (title, source) = titled(&reply("", "stop")).await;
    assert_eq!(source, TitleSource::Heuristic, "{title}");
    assert_eq!(
        title, PROMPT,
        "the quick title is the prompt's opening words"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_that_only_reasoned_gives_the_quick_title() {
    let (title, source) = titled(&reasoning_only("Thinking Process: a title.")).await;
    assert_eq!(source, TitleSource::Heuristic, "{title}");
    assert_eq!(
        title, PROMPT,
        "the quick title is the prompt's opening words"
    );
}
