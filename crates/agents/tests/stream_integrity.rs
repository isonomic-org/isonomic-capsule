// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A reply the model server did not finish is never recorded as complete.
//! A stream that ends with no finish reason, or fails part way, is a
//! transient error, so the host tries the step again. Against a scripted
//! model server and a stand-in worker program.

mod support;

use std::sync::Arc;
use std::time::Duration;

use agents::GatewayModel;
use gateway::Gateway;
use harness_core::future::BoxStream;
use harness_core::ErrorInfo;
use harness_host::{CancelToken, ModelClient};
use harness_log::{ModelEvent, ModelRequest};
use isonomic_client::SessionUpdate;
use isonomic_inference_testkit::write_script;
use test_support::model_server::{ScriptedModelServer, DAMAGED, HELLO, WORLD_AND_FINISH};

type Events = BoxStream<'static, Result<ModelEvent, ErrorInfo>>;

async fn next(stream: &mut Events) -> Option<Result<ModelEvent, ErrorInfo>> {
    std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await
}

/// Everything one model request yields from a gateway on `port`.
async fn reply(dir: &std::path::Path, port: u16) -> Vec<Result<ModelEvent, ErrorInfo>> {
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("small.gguf"), [0u8; 16]).unwrap();
    let program = write_script(dir, "stand-in", "#!/bin/sh\nexec /bin/sleep 3600\n");
    let gateway = Gateway::new(
        support::catalogue(),
        models,
        Some(program),
        Arc::new(support::Open),
        false,
    )
    .with_configure(Box::new(move |config| {
        config.port = Some(port);
        // The stand-in logs no listening line; the fake server answers for it.
        config.wait_for_listening_line = false;
        config.idle_unload = None;
        config.probe_interval = Duration::from_millis(20);
    }));
    let model = GatewayModel::new(Arc::new(gateway));
    let request: ModelRequest = serde_json::from_value(serde_json::json!({
        "model": "local:default",
        "params": {"max_output_tokens": 256, "reasoning": "off"},
        "system": "Be brief.",
        "messages": [{"role": "user", "content": [{"type": "text", "text": "Say hello"}]}],
        "tools": []
    }))
    .unwrap();
    let mut events = model.stream(request, CancelToken::default());
    let mut seen = Vec::new();
    while let Some(item) = tokio::time::timeout(Duration::from_secs(30), next(&mut events))
        .await
        .expect("the reply")
    {
        seen.push(item);
    }
    seen
}

fn text(seen: &[Result<ModelEvent, ErrorInfo>]) -> String {
    seen.iter()
        .filter_map(|e| match e {
            Ok(ModelEvent::Text(t)) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn done(seen: &[Result<ModelEvent, ErrorInfo>]) -> bool {
    seen.iter()
        .any(|e| matches!(e, Ok(ModelEvent::Done { .. })))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_with_no_finish_reason_is_an_error_and_never_complete() {
    let dir = tempfile::tempdir().unwrap();
    // The server writes the start of a reply and closes the connection.
    let server = ScriptedModelServer::start(&[HELLO]);
    let seen = reply(dir.path(), server.port()).await;

    assert_eq!(text(&seen), "Hello");
    assert!(!done(&seen), "a cut-off reply was reported complete");
    let Some(Err(error)) = seen.last() else {
        panic!("the stream did not end with an error: {seen:?}")
    };
    assert!(error.transient, "the host must be able to retry: {error:?}");
    // The engine's own `model.ended`, or the model client's word that the
    // stream ended before the server marked it complete.
    let cut = error.code == "model.ended"
        || (error.code == "model_unavailable" && error.message.contains("ended"));
    assert!(cut, "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_part_way_through_a_reply_is_transient() {
    let dir = tempfile::tempdir().unwrap();
    let damaged = format!("{HELLO}{DAMAGED}");
    let server = ScriptedModelServer::start(&[&damaged]);
    let seen = reply(dir.path(), server.port()).await;

    assert!(!done(&seen), "a failed reply was reported complete");
    let Some(Err(error)) = seen.last() else {
        panic!("the stream did not end with an error: {seen:?}")
    };
    assert!(error.transient, "the host must be able to retry: {error:?}");
    assert_eq!(error.code, "model_unavailable");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_reply_still_ends_complete() {
    let dir = tempfile::tempdir().unwrap();
    let whole = format!("{HELLO}{WORLD_AND_FINISH}");
    let server = ScriptedModelServer::start(&[&whole]);
    let seen = reply(dir.path(), server.port()).await;

    assert_eq!(text(&seen), "Hello world");
    assert!(matches!(seen.last(), Some(Ok(ModelEvent::Done { .. }))));
}

/// The whole path: the first answer is cut off, the host asks again, and
/// the turn's recorded reply is the whole second answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_reply_is_retried_and_the_turn_records_the_whole_one() {
    let dir = tempfile::tempdir().unwrap();
    let whole = format!("{HELLO}{WORLD_AND_FINISH}");
    let server = ScriptedModelServer::start(&[HELLO, &whole]);
    let chat = support::engine(dir.path(), server.port()).await;
    let session = chat.agents().create("chat").await.unwrap();
    let mut stream = chat.agents().subscribe(&session, 0).await.unwrap();
    chat.agents()
        .send_text(&session, "Say hello")
        .await
        .unwrap();

    let (mut attempts, mut replies, mut ended) = (Vec::new(), Vec::new(), None);
    while ended.is_none() {
        let next = tokio::time::timeout(Duration::from_secs(30), stream.next()).await;
        let Some(SessionUpdate::Event(event)) = next.expect("no update within 30 s") else {
            continue;
        };
        let value = serde_json::to_value(&*event).unwrap();
        match value["type"].as_str() {
            Some("attempt") => attempts.push(value),
            Some("assistant") => replies.push(value.to_string()),
            Some("turn.end") => ended = Some(value),
            _ => {}
        }
    }
    let ended = ended.unwrap();
    assert_eq!(ended["stop"], "done", "{ended}");
    // The cut-off answer is on record as a failed attempt that was retried,
    // not as the reply.
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0]["will_retry"], true, "{}", attempts[0]);
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert!(replies[0].contains("Hello world"), "{}", replies[0]);
    assert!(server.chats() >= 2);
}
