// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A model step whose reply is larger than the engine accepts fails with
//! `model.too_large`, not as a transient error the host would try again,
//! and none of the reply's tool calls is run. Against a scripted provider.

mod support;

use std::sync::Arc;
use std::time::Duration;

use agents::GatewayModel;
use broker::models::ModelsAnswer;
use broker::Models;
use gateway::providers::Providers;
use gateway::reply_bounds::{ARGUMENT_BYTES, TOOL_CALLS};
use gateway::Gateway;
use harness_host::{CancelToken, ModelClient};
use harness_log::{ModelEvent, ModelRequest};
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, Reply};
use support::{catalogue, Open};
use test_support::provider::{Answer, ScriptedProvider, CHAT_MODELS};
use vault::MemoryVault;

/// A gateway with the scripted provider connected as `example`; no local
/// model is asked.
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

fn call(index: usize, name: Option<&str>, arguments: &str) -> String {
    let mut function = serde_json::json!({"arguments": arguments});
    if let Some(name) = name {
        function["name"] = name.into();
    }
    let call = serde_json::json!({"index": index, "id": format!("call_{index}"),
                                  "type": "function", "function": function});
    let delta = serde_json::json!({"tool_calls": [call]});
    let chunk = serde_json::json!({"id": "c", "model": "small",
                                   "choices": [{"index": 0, "delta": delta}]});
    format!("data: {chunk}\n\n")
}

const FINISH: &str = "data: {\"id\":\"c\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n";

/// The step's events for `reply`, read to the end.
async fn step(reply: String) -> Vec<Result<ModelEvent, harness_core::ErrorInfo>> {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let gateway = gateway(dir.path(), &provider).await;
    provider.script("/v1/chat/completions", &[Answer::Cut(reply)]);
    let mut stream = GatewayModel::new(gateway).stream(request(), CancelToken::default());
    let mut seen = Vec::new();
    loop {
        let next = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx));
        match tokio::time::timeout(Duration::from_secs(30), next).await {
            Ok(Some(item)) => seen.push(item),
            Ok(None) => return seen,
            Err(_) => panic!("the step never ended"),
        }
    }
}

fn failed_too_large(seen: &[Result<ModelEvent, harness_core::ErrorInfo>], words: &str) {
    let Some(Err(error)) = seen.last() else {
        panic!("the step did not fail: {seen:?}");
    };
    assert_eq!(error.code, "model.too_large");
    assert!(!error.transient, "a reply too large would be tried again");
    assert!(error.message.contains(words), "{}", error.message);
    let ran = seen.iter().any(|e| {
        matches!(
            e,
            Ok(ModelEvent::ToolCall { .. }) | Ok(ModelEvent::Done { .. })
        )
    });
    assert!(!ran, "a reply past a bound was handed on as whole");
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_tool_calls_fail_the_step_for_good() {
    let reply: String = (0..TOOL_CALLS + 1)
        .map(|i| call(i, Some("lookup"), "{}"))
        .collect::<String>()
        + FINISH;
    failed_too_large(&step(reply).await, "too many tool calls");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_huge_argument_fails_the_step_for_good() {
    let piece = "x".repeat(64 << 10);
    let mut reply = call(0, Some("lookup"), "");
    for _ in 0..ARGUMENT_BYTES / piece.len() + 1 {
        reply += &call(0, None, &piece);
    }
    failed_too_large(&step(reply + FINISH).await, "arguments are too long");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_within_the_bounds_still_calls_its_tools() {
    let reply = (0..3)
        .map(|i| call(i, Some("lookup"), "{}"))
        .collect::<String>()
        + FINISH;
    let seen = step(reply).await;
    let calls = seen
        .iter()
        .filter(|e| matches!(e, Ok(ModelEvent::ToolCall { .. })))
        .count();
    assert_eq!(calls, 3, "{seen:?}");
    assert!(matches!(seen.last(), Some(Ok(ModelEvent::Done { .. }))));
}
