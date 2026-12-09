// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The one switch for remote models, against a scripted provider on
//! loopback and a local model on a scripted model server:
//!
//! - off, a remote chat is refused and nothing reaches the provider, and
//!   remote models are not listed;
//! - turning it off ends a remote reply part way, at once;
//! - local models are not touched by it;
//! - on again, remote chats work as before.

mod support;

use std::sync::Arc;

use broker::models::ModelsAnswer;
use broker::Models;
use futures_util::StreamExt;
use gateway::providers::Providers;
use gateway::{Gateway, REMOTE_ENDED, REMOTE_OFF};
use isonomic_proto::auth::Caller;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::models::{Message, StreamRequest};
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, ErrorCode, Reply};
use test_support::model_server::{ScriptedModelServer, HELLO, WORLD_AND_FINISH};
use test_support::provider::{Answer, ScriptedProvider, CHAT_END, CHAT_MODELS, CHAT_START};
use vault::MemoryVault;

const KEY: &str = "test-key-2b8e-do-not-print";
const CHAT: &str = "POST /v1/chat/completions";

/// A gateway with the local model `chat-small` on `port` and the scripted
/// provider connected as `example`.
async fn gateway(root: &std::path::Path, port: u16, provider: &ScriptedProvider) -> Gateway {
    let providers = Providers::open(root, Arc::new(MemoryVault::default())).unwrap();
    let gateway = support::local_gateway(root, port).with_providers(Arc::new(providers));
    provider.route("/v1/models", 200, CHAT_MODELS);
    let call = Call::ModelsProviderAdd(AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format: ProviderFormat::Chat,
        url: provider.url(),
        secret: ConnectionSecret::new(KEY),
    });
    assert!(matches!(
        gateway.answer(None, call).await.unwrap(),
        ModelsAnswer::Reply(Reply::Provider(_))
    ));
    gateway
}

fn hello(model: Option<&str>) -> StreamRequest {
    StreamRequest {
        model: model.map(str::to_string),
        messages: vec![Message::user("Say hello.")],
        ..Default::default()
    }
}

/// A reply read to its end: its text and the error that ended it.
async fn read(gateway: &Gateway, model: Option<&str>) -> (String, Option<String>) {
    let (_, mut stream) = gateway.chat(Caller::Shell, hello(model)).await.unwrap();
    let (mut text, mut error) = (String::new(), None);
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => text.push_str(&chunk.delta),
            Err(e) => error = Some(e.to_string()),
        }
    }
    (text, error)
}

async fn listed(gateway: &Gateway) -> Vec<String> {
    match gateway.answer(None, Call::ModelsList).await.unwrap() {
        ModelsAnswer::Reply(Reply::Models(models)) => models.into_iter().map(|m| m.id).collect(),
        _ => panic!("expected the model list"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn off_refuses_remote_chats_and_hides_remote_models_until_on_again() {
    let dir = tempfile::tempdir().unwrap();
    let server = ScriptedModelServer::start(&[HELLO]);
    let provider = ScriptedProvider::start();
    let whole = format!("{CHAT_START}{CHAT_END}");
    provider.route("/v1/chat/completions", 200, &whole);
    let gateway = gateway(dir.path(), server.port(), &provider).await;
    assert!(gateway.remote_models_on());
    assert!(listed(&gateway)
        .await
        .contains(&"example/small".to_string()));

    gateway.set_remote_models(false);
    assert!(!gateway.remote_models_on());
    let Err(refused) = gateway
        .chat(Caller::Shell, hello(Some("example/small")))
        .await
    else {
        panic!("a remote chat opened while remote models were off");
    };
    assert_eq!(refused.code, ErrorCode::ModelUnavailable);
    assert_eq!(refused.message, REMOTE_OFF);
    assert!(provider.seen(CHAT).is_empty(), "the provider was called");
    let models = listed(&gateway).await;
    assert!(
        models.iter().all(|id| !id.starts_with("example/")),
        "{models:?}"
    );
    assert!(models.contains(&"chat-small".to_string()));
    let info = Call::ModelsInfo {
        model: "example/small".into(),
    };
    let Err(refused) = gateway.answer(None, info).await else {
        panic!("a remote model's details while remote models were off");
    };
    assert_eq!(refused.code, ErrorCode::ModelUnavailable);
    let session = gateway
        .check_session_model(None, "example/small")
        .unwrap_err();
    assert_eq!(session.code, ErrorCode::ModelUnavailable);
    // Still known as a provider's model: a turn on it fails with the
    // switch's reason, not as an unknown model.
    assert!(gateway.remote_info("example/small").is_some());

    gateway.set_remote_models(true);
    let (text, error) = read(&gateway, Some("example/small")).await;
    assert_eq!((text.as_str(), error), ("Hello", None));
    assert_eq!(provider.seen(CHAT).len(), 1);
    assert!(listed(&gateway)
        .await
        .contains(&"example/small".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_it_off_ends_a_remote_reply_part_way() {
    let dir = tempfile::tempdir().unwrap();
    let server = ScriptedModelServer::start(&[HELLO]);
    let provider = ScriptedProvider::start();
    // The provider writes the start of a reply and then nothing, the
    // connection left open: only the switch ends this reply.
    let quiet = [Answer::Quiet(CHAT_START.to_string())];
    provider.script("/v1/chat/completions", &quiet);
    let gateway = gateway(dir.path(), server.port(), &provider).await;

    let request = hello(Some("example/small"));
    let (_, mut stream) = gateway.chat(Caller::Shell, request).await.unwrap();
    let first = test_support::bound::within("the first piece", stream.next()).await;
    let first = first.unwrap().unwrap();
    assert_eq!(first.delta, "Hel");

    gateway.set_remote_models(false);
    let ended = stream.next().await.expect("the stream says why it ended");
    let error = ended.expect_err("the reply went on after the switch");
    assert!(error.to_string().contains(REMOTE_ENDED), "{error}");
    assert!(stream.next().await.is_none(), "nothing follows the error");
}

#[tokio::test(flavor = "multi_thread")]
async fn local_models_do_not_feel_the_switch() {
    let dir = tempfile::tempdir().unwrap();
    let reply = format!("{HELLO}{WORLD_AND_FINISH}");
    let server = ScriptedModelServer::start(&[&reply]);
    let provider = ScriptedProvider::start();
    let gateway = gateway(dir.path(), server.port(), &provider).await;
    gateway.set_remote_models(false);

    let (text, error) = read(&gateway, Some("chat-small")).await;
    assert_eq!((text.as_str(), error), ("Hello world", None));
    assert!(provider.seen(CHAT).is_empty());
    gateway.shutdown().await;
}
