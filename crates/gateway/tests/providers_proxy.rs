// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A provider at a plain `http` address is this computer's own, and is
//! never called through a proxy: a proxy named in the engine's
//! environment would be handed the key in the clear.
//!
//! The proxy is read from the process's environment once, so this test is
//! alone in its file: it sets the variables before any client is made.

use std::sync::Arc;

use broker::models::ModelsAnswer;
use broker::Models;
use capsule_core::{RamDenial, RamGate};
use futures_util::StreamExt;
use gateway::providers::Providers;
use gateway::Gateway;
use isonomic_model_library::Manifest as Library;
use isonomic_proto::auth::Caller;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::models::{Message, StreamRequest};
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, Reply};
use test_support::provider::{ScriptedProvider, CHAT_END, CHAT_MODELS, CHAT_START};
use vault::MemoryVault;

const KEY: &str = "test-key-0d42-do-not-print";

struct Admit;

impl RamGate for Admit {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

#[test]
fn a_plain_http_provider_is_not_called_through_the_proxy() {
    // A proxy that would answer anything it was asked, and record it.
    let proxy = ScriptedProvider::start();
    proxy.route("/v1/models", 200, CHAT_MODELS);
    let address = format!("http://127.0.0.1:{}", proxy.port());
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        std::env::set_var(name, &address);
    }
    // Nothing exempts this computer's own addresses but the engine.
    for name in ["NO_PROXY", "no_proxy"] {
        std::env::remove_var(name);
    }

    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, CHAT_MODELS);
    provider.route(
        "/v1/chat/completions",
        200,
        &format!("{CHAT_START}{CHAT_END}"),
    );
    let dir = tempfile::tempdir().unwrap();
    let providers = Providers::open(dir.path(), Arc::new(MemoryVault::default())).unwrap();
    let models = dir.path().join("models");
    let gateway = Gateway::new(Library::builtin(), models, None, Arc::new(Admit), false)
        .with_providers(Arc::new(providers));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let call = Call::ModelsProviderAdd(AddProvider {
            name: "Example Models".into(),
            key: Some("example".into()),
            format: ProviderFormat::Chat,
            url: provider.url(),
            secret: ConnectionSecret::new(KEY),
        });
        let added = gateway.answer(None, call).await.unwrap();
        assert!(matches!(added, ModelsAnswer::Reply(Reply::Provider(_))));
        let request = StreamRequest {
            project: None,
            model: Some("example/small".into()),
            messages: vec![Message::user("Say hello.")],
            tools: Vec::new(),
            temperature: None,
            max_tokens: Some(32),
            reasoning: None,
        };
        let (_, mut stream) = gateway.chat(Caller::Shell, request).await.unwrap();
        let mut text = String::new();
        while let Some(chunk) = stream.next().await {
            text.push_str(&chunk.unwrap().delta);
        }
        assert_eq!(text, "Hello");
    });

    // Both calls went straight to the provider; the proxy saw neither.
    assert_eq!(provider.seen("GET /v1/models").len(), 1);
    assert_eq!(provider.seen("POST /v1/chat/completions").len(), 1);
    assert_eq!(proxy.requests(), 0, "the proxy was handed a request");
}
