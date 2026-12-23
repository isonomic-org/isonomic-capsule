// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the engine holds to when a provider misbehaves on the wire:
//!
//! - a redirect is never followed, so the key reaches no second address;
//! - a reply cut before it said why it stopped is an error, not an answer;
//! - a provider that goes quiet ends the reply;
//! - a key the provider quotes back in its model list is neither saved
//!   nor shown.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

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
use isonomic_proto::providers::{AddProvider, ModelProvider, ProviderFormat};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use test_support::provider::{
    Answer, ScriptedProvider, CHAT_END, CHAT_MODELS, CHAT_START, MESSAGES_START,
};
use vault::MemoryVault;

const KEY: &str = "test-key-51c9-do-not-print";
const MESSAGES_MODELS: &str = r#"{"data":[{"type":"model","id":"m-large"}],"has_more":false}"#;

struct Admit;

impl RamGate for Admit {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

/// A gateway whose providers may go quiet for `quiet`.
fn gateway(dir: &Path, quiet: Option<Duration>) -> Gateway {
    let mut providers = Providers::open(dir, Arc::new(MemoryVault::default())).unwrap();
    if let Some(quiet) = quiet {
        providers = providers.with_quiet(quiet);
    }
    let models = dir.join("models");
    Gateway::new(Library::builtin(), models, None, Arc::new(Admit), false)
        .with_providers(Arc::new(providers))
}

async fn add(
    gateway: &Gateway,
    provider: &ScriptedProvider,
    format: ProviderFormat,
) -> Result<ModelProvider, WireError> {
    let call = Call::ModelsProviderAdd(AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format,
        url: provider.url(),
        secret: ConnectionSecret::new(KEY),
    });
    match gateway.answer(None, call).await? {
        ModelsAnswer::Reply(Reply::Provider(provider)) => Ok(provider),
        _ => panic!("expected a provider"),
    }
}

fn hello(model: &str) -> StreamRequest {
    StreamRequest {
        project: None,
        model: Some(model.into()),
        messages: vec![Message::user("Say hello.")],
        tools: Vec::new(),
        temperature: None,
        max_tokens: Some(32),
        reasoning: None,
    }
}

/// A reply read to its end: its text, its finish reason, and the error
/// that ended it, if one did.
async fn read(gateway: &Gateway, model: &str) -> (String, Option<String>, Option<String>) {
    let (_, mut stream) = gateway.chat(Caller::Shell, hello(model)).await.unwrap();
    let (mut text, mut finish, mut error) = (String::new(), None, None);
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => {
                assert!(error.is_none(), "nothing follows an error");
                text.push_str(&chunk.delta);
                finish = chunk.finish_reason.or(finish);
            }
            Err(e) => error = Some(e.to_string()),
        }
    }
    (text, finish, error)
}

#[tokio::test]
async fn a_redirect_is_never_followed() {
    let elsewhere = ScriptedProvider::start();
    elsewhere.route("/v1/models", 200, CHAT_MODELS);
    elsewhere.route(
        "/v1/chat/completions",
        200,
        &format!("{CHAT_START}{CHAT_END}"),
    );
    let models = format!("{}/models", elsewhere.url());
    let chat = format!("{}/chat/completions", elsewhere.url());

    for status in [301, 302, 303, 307, 308] {
        // The model list redirects: the provider is not connected, and
        // nothing is kept.
        let provider = ScriptedProvider::start();
        provider.script("/v1/models", &[Answer::Redirect(status, models.clone())]);
        let dir = tempfile::tempdir().unwrap();
        let gateway = gateway(dir.path(), None);
        let refused = add(&gateway, &provider, ProviderFormat::Chat).await;
        assert_eq!(
            refused.unwrap_err().code,
            ErrorCode::ProviderRefused,
            "{status}"
        );
        assert!(!dir.path().join("providers.json").exists(), "{status}");

        // A chat redirects: the reply fails, and the request went nowhere.
        provider.route("/v1/models", 200, CHAT_MODELS);
        provider.script(
            "/v1/chat/completions",
            &[Answer::Redirect(status, chat.clone())],
        );
        add(&gateway, &provider, ProviderFormat::Chat)
            .await
            .unwrap();
        let opened = gateway.chat(Caller::Shell, hello("example/small")).await;
        let error = opened.err().expect("a redirected chat fails");
        assert_eq!(error.code, ErrorCode::ModelUnavailable, "{status}");
        assert!(!error.message.contains(KEY));
        assert_eq!(provider.seen("POST /v1/chat/completions").len(), 1);
    }
    assert_eq!(elsewhere.requests(), 0, "the key reached a second address");
}

#[tokio::test]
async fn a_reply_cut_before_its_finish_reason_is_an_error() {
    let cases = [
        (
            ProviderFormat::Chat,
            CHAT_MODELS,
            "/v1/chat/completions",
            CHAT_START,
            "small",
            "Hel",
        ),
        (
            ProviderFormat::Messages,
            MESSAGES_MODELS,
            "/v1/messages",
            MESSAGES_START,
            "m-large",
            "Hello",
        ),
    ];
    for (format, models, path, start, model, written) in cases {
        let provider = ScriptedProvider::start();
        provider.route("/v1/models", 200, models);
        provider.script(path, &[Answer::Cut(start.to_string())]);
        let dir = tempfile::tempdir().unwrap();
        let gateway = gateway(dir.path(), None);
        add(&gateway, &provider, format).await.unwrap();
        let (text, finish, error) = read(&gateway, &format!("example/{model}")).await;
        // What arrived is handed on, and then the reply ends in an error:
        // never as a short answer that looks whole.
        assert_eq!(text, written);
        assert_eq!(finish, None);
        assert!(error.is_some(), "{format:?}: a cut reply ended quietly");
    }

    // A chat reply that gave its finish reason is whole, with or without
    // the closing frame.
    let whole = format!("{CHAT_START}{CHAT_END}");
    let unclosed = whole.trim_end().trim_end_matches("data: [DONE]");
    assert_ne!(unclosed, whole);
    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, CHAT_MODELS);
    provider.script("/v1/chat/completions", &[Answer::Cut(unclosed.to_string())]);
    let dir = tempfile::tempdir().unwrap();
    let gateway = gateway(dir.path(), None);
    add(&gateway, &provider, ProviderFormat::Chat)
        .await
        .unwrap();
    let (text, finish, error) = read(&gateway, "example/small").await;
    assert_eq!((text.as_str(), finish.as_deref()), ("Hello", Some("stop")));
    assert_eq!(error, None);
}

/// The engine's limit is two minutes; the test's provider is given a
/// short one. The scripted provider never writes again, so only the
/// limit can end these replies: no timing decides the outcome.
#[tokio::test]
async fn a_provider_that_goes_quiet_ends_the_reply() {
    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, CHAT_MODELS);
    let dir = tempfile::tempdir().unwrap();
    let gateway = gateway(dir.path(), Some(Duration::from_millis(250)));
    add(&gateway, &provider, ProviderFormat::Chat)
        .await
        .unwrap();

    // Quiet between the pieces of a reply.
    provider.script(
        "/v1/chat/completions",
        &[Answer::Quiet(CHAT_START.to_string())],
    );
    let (text, finish, error) = read(&gateway, "example/small").await;
    assert!(text.is_empty() || text == "Hel", "{text}");
    assert_eq!(finish, None);
    let error = error.expect("a quiet provider ends the reply in an error");
    assert!(error.contains("took too long"), "{error}");

    // Quiet before it answers at all.
    provider.script("/v1/chat/completions", &[Answer::Silent]);
    let opened = gateway.chat(Caller::Shell, hello("example/small")).await;
    let error = opened.err().expect("a silent provider fails the chat");
    assert_eq!(error.code, ErrorCode::ModelUnavailable);
    assert!(error.message.contains("took too long"), "{}", error.message);
}

#[tokio::test]
async fn a_key_quoted_in_the_model_list_is_neither_saved_nor_shown() {
    let list = format!(
        r#"{{"data":[{{"id":"small"}},{{"id":"leak-{KEY}"}},{{"id":"named","name":"Model {KEY}"}},{{"id":"shown","display_name":"{KEY}"}}]}}"#
    );
    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, &list);
    let dir = tempfile::tempdir().unwrap();
    let gateway = gateway(dir.path(), None);
    let connected = add(&gateway, &provider, ProviderFormat::Chat)
        .await
        .unwrap();
    // The model whose id holds the key is left out; the others stay, the
    // key cut out of their names.
    assert_eq!(connected.models, 3);
    let file = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(!file.contains(KEY), "{file}");
    let ModelsAnswer::Reply(Reply::Models(models)) =
        gateway.answer(None, Call::ModelsList).await.unwrap()
    else {
        panic!("expected models");
    };
    let remote: Vec<_> = models.iter().filter(|m| m.remote).collect();
    let ids: Vec<&str> = remote.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["example/small", "example/named", "example/shown"]);
    assert_eq!(remote[1].name, "Model [key]");
    assert_eq!(remote[2].name, "[key]");
    assert!(!serde_json::to_string(&models).unwrap().contains(KEY));

    // Listed again at the next start, the same holds.
    gateway.refresh_providers().await;
    let file = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(!file.contains(KEY), "{file}");
}
