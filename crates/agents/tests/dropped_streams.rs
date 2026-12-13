// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A model step the host gives up on lets go of its request at once, so
//! the model server's place for it is freed: when the host drops the
//! step's stream while the reply sends only tool-call pieces (nothing the
//! step passes on), and when the step is cancelled while the server has
//! not answered at all, and when the step is cancelled while the host
//! holds its stream unread and full. Against a scripted provider that
//! keeps its side of each connection open.

mod support;

use std::sync::Arc;
use std::time::Duration;

use agents::GatewayModel;
use broker::models::ModelsAnswer;
use broker::Models;
use gateway::providers::Providers;
use gateway::Gateway;
use harness_host::{CancelToken, ModelClient};
use harness_log::ModelRequest;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, Reply};
use support::{catalogue, Open};
use test_support::provider::{Answer, ScriptedProvider, CHAT_MODELS};
use vault::MemoryVault;

async fn gateway(root: &std::path::Path, provider: &ScriptedProvider) -> Arc<Gateway> {
    let providers = Providers::open(root, Arc::new(MemoryVault::default())).unwrap();
    let gateway = Gateway::new(
        catalogue(),
        root.join("models"),
        None,
        Arc::new(Open),
        false,
    )
    .with_providers(Arc::new(providers));
    provider.route("/v1/models", 200, CHAT_MODELS);
    let call = Call::ModelsProviderAdd(AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format: ProviderFormat::Chat,
        url: provider.url(),
        secret: ConnectionSecret::new("test-key"),
    });
    let added = gateway.answer(None, call).await.unwrap();
    assert!(matches!(added, ModelsAnswer::Reply(Reply::Provider(_))));
    Arc::new(gateway)
}

fn request() -> ModelRequest {
    serde_json::from_value(serde_json::json!({
        "model": "example/small",
        "params": {"max_output_tokens": 256, "reasoning": "off"},
        "system": "Use the tools.",
        "messages": [{"role": "user", "content": [{"type": "text", "text": "Which tea?"}]}],
        "tools": [{"name": "lookup", "description": "Look something up.",
                   "input_schema": {"type": "object"},
                   "kind": "engine", "concurrency": "parallel"}]
    }))
    .unwrap()
}

/// One tool-call piece: the step keeps it and sends nothing.
const TOOL_PIECE: &str = "data: {\"id\":\"c\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"lookup\",\"arguments\":\"\"}}]}}]}\n\n";

/// The provider's connection is closed by the engine. A step that kept
/// it would leave this waiting: the failure, after a generous bound.
async fn closed(provider: &Arc<ScriptedProvider>) {
    let provider = Arc::clone(provider);
    let waited = tokio::task::spawn_blocking(move || provider.wait_closed(0));
    match tokio::time::timeout(Duration::from_secs(30), waited).await {
        Ok(done) => done.unwrap(),
        Err(_) => panic!("the request was kept after the step was given up"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_step_lets_go_of_a_reply_that_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(ScriptedProvider::start());
    let gateway = gateway(dir.path(), &provider).await;
    provider.script("/v1/chat/completions", &[Answer::Quiet(TOOL_PIECE.into())]);
    let stream = GatewayModel::new(gateway).stream(request(), CancelToken::default());
    let provider_wait = Arc::clone(&provider);
    // The piece has reached the engine once the connection is left open.
    tokio::task::spawn_blocking(move || provider_wait.wait_open(0))
        .await
        .unwrap();
    drop(stream);
    closed(&provider).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_step_lets_go_of_a_server_that_has_not_answered() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(ScriptedProvider::start());
    let gateway = gateway(dir.path(), &provider).await;
    provider.script("/v1/chat/completions", &[Answer::Silent]);
    let cancel = CancelToken::default();
    let _stream = GatewayModel::new(gateway).stream(request(), cancel.clone());
    let provider_wait = Arc::clone(&provider);
    tokio::task::spawn_blocking(move || provider_wait.wait_open(0))
        .await
        .unwrap();
    cancel.cancel();
    closed(&provider).await;
}

/// One piece of text: the step passes it on.
const TEXT_PIECE: &str = "data: {\"id\":\"c\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"tea \"}}]}\n\n";

#[tokio::test]
async fn a_cancelled_step_lets_go_of_a_reply_the_host_stopped_reading() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(ScriptedProvider::start());
    let gateway = gateway(dir.path(), &provider).await;
    // More pieces than the step's stream holds, then the connection left
    // open: the step waits on the host with the request still open.
    let pieces = TEXT_PIECE.repeat(200);
    provider.script("/v1/chat/completions", &[Answer::Quiet(pieces)]);
    let cancel = CancelToken::default();
    let _unread = GatewayModel::new(gateway).stream(request(), cancel.clone());
    let provider_wait = Arc::clone(&provider);
    tokio::task::spawn_blocking(move || provider_wait.wait_open(0))
        .await
        .unwrap();
    // Every piece written is in the engine's socket: on a paused clock the
    // runtime is idle only once the step has filled its stream and waits.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_millis(1)).await;
    tokio::time::resume();
    cancel.cancel();
    closed(&provider).await;
}
