// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The one switch for remote models, against a scripted provider on
//! loopback and a local model on a scripted model server:
//!
//! - off, a remote chat or session is refused as `remote_disabled` and
//!   nothing reaches the provider, while remote models stay listed;
//! - turning it off ends a remote reply part way, at once;
//! - the person's choice holds after a restart, and one that could not be
//!   kept says so;
//! - local models are not touched by it;
//! - on again, remote chats work as before.

mod support;

use std::sync::Arc;

use broker::models::ModelsAnswer;
use broker::{Models, Outbox};
use futures_util::StreamExt;
use gateway::providers::Providers;
use gateway::{Gateway, REMOTE_ENDED, REMOTE_OFF};
use isonomic_proto::auth::Caller;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::models::{Message, StopReason, StreamRequest};
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, ErrorCode, Event, Reply, ServerMessage};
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
        project: None,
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
async fn off_refuses_remote_chats_and_keeps_remote_models_listed() {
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
    assert_eq!(refused.code, ErrorCode::RemoteDisabled);
    assert_eq!(refused.message, REMOTE_OFF);
    assert!(provider.seen(CHAT).is_empty(), "the provider was called");
    let models = listed(&gateway).await;
    assert!(models.contains(&"example/small".to_string()));
    assert!(models.contains(&"chat-small".to_string()));
    let info = Call::ModelsInfo {
        model: "example/small".into(),
    };
    assert!(gateway.answer(None, info).await.is_ok());
    let session = gateway
        .check_session_model(None, "example/small")
        .unwrap_err();
    assert_eq!(session.code, ErrorCode::RemoteDisabled);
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

#[tokio::test(flavor = "multi_thread")]
async fn on_the_wire_a_reply_the_switch_ends_is_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let quiet = [Answer::Quiet(CHAT_START.to_string())];
    provider.script("/v1/chat/completions", &quiet);
    let gateway = gateway(dir.path(), 9, &provider).await;

    let call = Call::ModelsStream(hello(Some("example/small")));
    let ModelsAnswer::Stream { start, .. } = gateway.answer(None, call).await.unwrap() else {
        panic!("expected a stream");
    };
    let (outbox, mut rx) = Outbox::new(1 << 20);
    let (_cancel, cancelled) = tokio::sync::oneshot::channel();
    let task = start(7, outbox, cancelled);
    let mut chunks = Vec::new();
    while let Some(message) = test_support::bound::within("a chunk", rx.recv()).await {
        let ServerMessage::Event {
            event: Event::ModelChunk(chunk),
            ..
        } = message
        else {
            panic!("expected a chunk: {message:?}");
        };
        if chunks.is_empty() {
            gateway.set_remote_models(false);
        }
        chunks.push(chunk);
    }
    test_support::bound::within("the stream's end", task)
        .await
        .unwrap();
    assert_eq!(chunks[0].text, "Hel");
    let last = chunks.last().unwrap();
    assert_eq!(last.stop, Some(StopReason::Cancelled));
    assert!(last.error.is_none(), "{last:?}");
}

/// The gateway over what an earlier one kept in `root`.
fn reopened(root: &std::path::Path) -> Gateway {
    let providers = Providers::open(root, Arc::new(MemoryVault::default())).unwrap();
    support::local_gateway(root, 9).with_providers(Arc::new(providers))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_persons_choice_holds_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    // Never chosen: on.
    assert!(reopened(dir.path()).remote_models_on());

    let first = gateway(dir.path(), 9, &provider).await;
    let mut state = first.remote_models_state();
    first.choose_remote_models(false).unwrap();
    assert!(!*state.borrow_and_update());
    let second = reopened(dir.path());
    assert!(!second.remote_models_on());
    assert_eq!(second.providers().unwrap().list().len(), 1);

    second.choose_remote_models(true).unwrap();
    assert!(second.remote_models_on());
    assert!(reopened(dir.path()).remote_models_on());
    // Off for one run only, whatever the person chose.
    second.set_remote_models(false);
    assert!(reopened(dir.path()).remote_models_on());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_that_cannot_be_kept_says_so_and_off_still_holds() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = reopened(dir.path());
    // The file is written beside itself first; a folder in the way of
    // that stops every save.
    let blocked = dir.path().join("providers.json.tmp");
    std::fs::create_dir(&blocked).unwrap();

    let error = gateway.choose_remote_models(false).unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    assert!(!gateway.remote_models_on(), "off holds for this run");
    assert_eq!(gateway.providers().unwrap().kept_remote(), None);
    // On is followed only once it is kept.
    assert!(gateway.choose_remote_models(true).is_err());
    assert!(!gateway.remote_models_on());

    std::fs::remove_dir(&blocked).unwrap();
    gateway.choose_remote_models(true).unwrap();
    assert!(gateway.remote_models_on());
}

#[tokio::test(flavor = "multi_thread")]
async fn providers_are_listed_again_only_once_remote_models_are_on() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let first = gateway(dir.path(), 9, &provider).await;
    first.choose_remote_models(false).unwrap();

    // The new engine's key store is empty, which a listing finds out.
    let second = Arc::new(reopened(dir.path()));
    let error = || second.providers().unwrap().list()[0].error.clone();
    let listing = tokio::spawn(second.keep_providers_listed());
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(error(), None, "nothing is listed while off");

    second.choose_remote_models(true).unwrap();
    let found = async {
        while error().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    let limit = std::time::Duration::from_secs(10);
    tokio::time::timeout(limit, found).await.unwrap();

    drop(second);
    tokio::time::timeout(limit, listing).await.unwrap().unwrap();
}
