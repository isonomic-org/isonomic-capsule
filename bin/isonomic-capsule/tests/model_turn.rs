// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine binary end to end, as a test of the whole engine drives it
//! (`whole_engine`). Over the SDK's client: the recommended model, its
//! download, one streamed turn stopped after its first word, and that turn
//! continued to its end.

#![cfg(unix)]

mod whole_engine;

use whole_engine::{until_turn_end, Engine};

fn main() {
    whole_engine::main(
        "a_turn_is_stopped_and_continued_on_a_downloaded_model",
        a_turn_is_stopped_and_continued_on_a_downloaded_model(),
    );
}

async fn a_turn_is_stopped_and_continued_on_a_downloaded_model() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    whole_engine::bundle(root);
    whole_engine::script(root, r#"{"reply":"One, two, three.","hold_after":1}"#);
    whole_engine::write_catalogue(root).await;
    let (engine, shell) = Engine::start(root).await;
    let log = whole_engine::capsule(root).join("logs/engine.log");
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("model catalogue: the test catalogue"),
        "{text}"
    );

    assert_eq!(
        shell.models().recommended(None).await.unwrap().model,
        "tiny"
    );
    whole_engine::install_model(&shell).await;

    let token = shell.grant(whole_engine::chat_manifest()).await.unwrap();
    let chat = shell.scoped(token);
    let agents = chat.agents();
    let session = agents.create("chat").await.unwrap();
    let mut stream = agents.subscribe(&session, 0).await.unwrap();
    agents.send_text(&session, "Count to three").await.unwrap();
    // The server holds the reply after its first word; the person stops it.
    let (first, ended) = until_turn_end(&mut stream, async || {
        agents.cancel(&session).await.unwrap();
    })
    .await;
    // The live text may stop short of white space the host had not sent
    // yet when the turn stopped; the reply kept to continue from has it
    // (checked below).
    assert_eq!(first.trim_end(), "One,");
    assert_ne!(ended["stop"], "done", "{ended}");

    agents.continue_reply(&session).await.unwrap();
    let (rest, ended) = until_turn_end(&mut stream, async || {}).await;
    assert_eq!(ended["stop"], "done", "{ended}");
    assert_eq!(rest, "two, three.");
    // The continued request ended with the reply kept so far.
    let continued = whole_engine::asked(root)
        .into_iter()
        .find(|r| r["messages"].as_array().unwrap().last().unwrap()["role"] == "assistant")
        .expect("a continued request");
    let kept = continued["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(kept["content"], "One, ", "{continued}");

    engine.stop(&shell).await;
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("stopped"), "{text}");
}
