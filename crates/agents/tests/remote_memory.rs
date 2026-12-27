// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A model request that carries the person's memories never reaches a
//! remote provider: on a connected provider's model it fails with a
//! reason a person can read and the provider receives nothing, while the
//! same request runs on a local model. Against a scripted provider and the
//! inference testkit's fake model server.

mod support;

use std::sync::Arc;
use std::time::Duration;

use agents::{GatewayModel, MEMORY_REFUSAL, MEMORY_STAYS_LOCAL};
use broker::models::ModelsAnswer;
use broker::Models;
use gateway::providers::Providers;
use gateway::Gateway;
use harness_core::PrivacyTag;
use harness_host::{CancelToken, ModelClient};
use harness_log::{ModelEvent, ModelRequest};
use isonomic_inference_testkit::{write_script, FakeModelServer};
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, Reply};
use support::{catalogue, Open};
use test_support::provider::{ScriptedProvider, CHAT_END, CHAT_MODELS, CHAT_START};
use vault::MemoryVault;

const KEY: &str = "test-key-c07d-do-not-print";
const CHATS: &str = "POST /v1/chat/completions";

/// A gateway with the scripted provider connected as `example` and the
/// local model served on `port`.
async fn gateway(root: &std::path::Path, provider: &ScriptedProvider, port: u16) -> Arc<Gateway> {
    let models = root.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("small.gguf"), [0u8; 16]).unwrap();
    let program = write_script(root, "stand-in", "#!/bin/sh\nexec /bin/sleep 3600\n");
    let providers = Providers::open(root, Arc::new(MemoryVault::default())).unwrap();
    let gateway = Gateway::new(catalogue(), models, Some(program), Arc::new(Open), false)
        .with_configure(Box::new(move |config| {
            config.port = Some(port);
            // The stand-in logs no listening line; the fake server answers for it.
            config.wait_for_listening_line = false;
            config.idle_unload = None;
            config.probe_interval = Duration::from_millis(20);
        }))
        .with_providers(Arc::new(providers));
    provider.route("/v1/models", 200, CHAT_MODELS);
    let call = Call::ModelsProviderAdd(AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format: ProviderFormat::Chat,
        url: provider.url(),
        secret: ConnectionSecret::new(KEY),
    });
    let added = gateway.answer(None, call).await.unwrap();
    assert!(matches!(added, ModelsAnswer::Reply(Reply::Provider(_))));
    Arc::new(gateway)
}

/// A plain request on `model`, tagged as holding memories when `memory`.
fn request(model: &str, memory: bool) -> ModelRequest {
    let mut request: ModelRequest = serde_json::from_value(serde_json::json!({
        "model": model,
        "params": {"max_output_tokens": 64, "reasoning": "off"},
        "system": "Answer in a word.",
        "messages": [{"role": "user", "content": [{"type": "text", "text": "Which tea?"}]}]
    }))
    .unwrap();
    if memory {
        request.privacy.push(PrivacyTag::ContainsMemory);
    }
    request
}

/// Every event of one model request, to its end.
async fn events(model: &GatewayModel, request: ModelRequest) -> Vec<Result<ModelEvent, String>> {
    let mut stream = model.stream(request, CancelToken::default());
    let mut seen = Vec::new();
    loop {
        let next = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx));
        // A guard against a hang only; nothing is timed.
        let next = tokio::time::timeout(Duration::from_secs(30), next).await;
        let Some(item) = next.expect("the reply") else {
            return seen;
        };
        seen.push(item.map_err(|e| format!("{}: {}", e.code, e.message)));
    }
}

fn done(seen: &[Result<ModelEvent, String>]) -> bool {
    matches!(seen.last(), Some(Ok(ModelEvent::Done { .. })))
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_is_refused_on_a_remote_model_and_nothing_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    provider.route(
        "/v1/chat/completions",
        200,
        &format!("{CHAT_START}{CHAT_END}"),
    );
    let local = FakeModelServer::start().await;
    let model = GatewayModel::new(gateway(dir.path(), &provider, local.port()).await);

    let seen = events(&model, request("example/small", true)).await;
    assert_eq!(
        seen,
        [Err(format!("{MEMORY_STAYS_LOCAL}: {MEMORY_REFUSAL}"))],
        "the turn fails with the reason, and only that"
    );
    assert!(provider.seen(CHATS).is_empty(), "the provider was sent it");

    // The same conversation without memories goes to the provider.
    let seen = events(&model, request("example/small", false)).await;
    assert!(done(&seen), "{seen:?}");
    assert_eq!(provider.seen(CHATS).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_runs_on_a_local_model() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let local = FakeModelServer::start().await;
    let model = GatewayModel::new(gateway(dir.path(), &provider, local.port()).await);

    for name in ["local:default", "chat-small"] {
        let seen = events(&model, request(name, true)).await;
        assert!(done(&seen), "{name}: {seen:?}");
    }
    assert!(provider.seen(CHATS).is_empty());
}
