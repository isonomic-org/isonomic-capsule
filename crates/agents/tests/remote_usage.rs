// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session step on a remote model reports the provider's own usage, so
//! the session's log keeps it under the session's app. The gateway's book
//! does not count it a second time. Against a scripted provider.

mod support;

use std::sync::Arc;

use agents::GatewayModel;
use broker::models::ModelsAnswer;
use broker::Models;
use gateway::providers::Providers;
use gateway::Gateway;
use harness_core::Usage;
use harness_host::{CancelToken, ModelClient};
use harness_log::{ModelEvent, ModelRequest};
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, Reply};
use support::{catalogue, Open};
use test_support::provider::{ScriptedProvider, CHAT_MODELS};
use vault::MemoryVault;

/// "Hello", its finish reason, then its usage in a chunk of its own.
const REPLY: &str = "data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"}}]}\n\n\
data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[],\"usage\":{\"prompt_tokens\":21,\"completion_tokens\":5,\"total_tokens\":26}}\n\n\
data: [DONE]\n\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_step_reports_the_providers_own_usage() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let providers = Providers::open(dir.path(), Arc::new(MemoryVault::default())).unwrap();
    let gateway = Gateway::new(
        catalogue(),
        dir.path().join("models"),
        None,
        Arc::new(Open),
        false,
    )
    .with_providers(Arc::new(providers));
    provider.route("/v1/models", 200, CHAT_MODELS);
    provider.route("/v1/chat/completions", 200, REPLY);
    let call = Call::ModelsProviderAdd(AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format: ProviderFormat::Chat,
        url: provider.url(),
        secret: ConnectionSecret::new("test-key"),
    });
    let added = gateway.answer(None, call).await.unwrap();
    assert!(matches!(added, ModelsAnswer::Reply(Reply::Provider(_))));
    let gateway = Arc::new(gateway);

    let request: ModelRequest = serde_json::from_value(serde_json::json!({
        "model": "example/small",
        "params": {"max_output_tokens": 256, "reasoning": "off"},
        "system": "Be brief.",
        "messages": [{"role": "user", "content": [{"type": "text", "text": "Hello?"}]}]
    }))
    .unwrap();
    let model = GatewayModel::new(Arc::clone(&gateway));
    let mut stream = model.stream(request, CancelToken::default());
    let mut seen = Vec::new();
    loop {
        let next = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx));
        match test_support::bound::within("the next event", next).await {
            Some(item) => seen.push(item),
            None => break,
        }
    }
    let Some(Ok(ModelEvent::Done { usage, .. })) = seen.last() else {
        panic!("the step did not end: {seen:?}");
    };
    let expected = Usage {
        input_tokens: 21,
        output_tokens: 5,
        ..Usage::default()
    };
    assert_eq!(*usage, expected);
    assert!(gateway.remote_usage().unwrap().entries().is_empty());
}
