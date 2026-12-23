// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What remote models used, against a scripted provider on loopback:
//!
//! - a chat-format reply's usage, sent after its finish reason, reaches
//!   the caller's last chunk on the wire and the book, under the app;
//! - a messages-format reply's figures, reported in two events, are taken
//!   together, and a project of an app is kept apart from the app;
//! - a reply the switch ends counts what was reported up to then;
//! - the book is still there after a restart, and never holds the key;
//! - a count recorded just before the shutdown is on disk after it;
//! - a messages-format reply's finish is handed on at once, never held.

mod support;

use std::sync::Arc;
use std::time::Duration;

use broker::models::ModelsAnswer;
use broker::{Models, Outbox};
use futures_util::StreamExt;
use gateway::providers::Providers;
use gateway::remote_usage::{Spent, USAGE_FILE};
use gateway::{Gateway, UsageBook, UsageKey, REMOTE_ENDED};
use isonomic_proto::auth::Caller;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::manifest::ModelAccess;
use isonomic_proto::models::{Message, StopReason, StreamRequest};
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, Capabilities, Event, Manifest, Reply, ServerMessage};
use test_support::model_server::{ScriptedModelServer, HELLO};
use test_support::provider::{Answer, ScriptedProvider, CHAT_MODELS, CHAT_START, MESSAGES_START};
use vault::MemoryVault;

const KEY: &str = "test-key-51c0-do-not-print";
const APP: &str = "com.isonomic.notes";

/// "Hello" in the chat format: the finish reason, then the usage in a
/// chunk of its own, as chat-format providers send it.
const CHAT_WITH_USAGE: &str = "data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"}}]}\n\n\
data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":2,\"total_tokens\":13}}\n\n\
data: [DONE]\n\n";
const MESSAGES_MODELS: &str = r#"{"data":[{"type":"model","id":"m-large"}],"has_more":false}"#;
/// The rest of [`MESSAGES_START`]: its stop, with 7 output tokens.
const MESSAGES_END: &str = "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":7}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

async fn gateway(
    root: &std::path::Path,
    provider: &ScriptedProvider,
    format: ProviderFormat,
) -> Gateway {
    gateway_held(root, provider, format, None).await
}

/// As [`gateway`], with a finish held for `hold` where the format needs it.
async fn gateway_held(
    root: &std::path::Path,
    provider: &ScriptedProvider,
    format: ProviderFormat,
    hold: Option<Duration>,
) -> Gateway {
    let server = ScriptedModelServer::start(&[HELLO]);
    let mut providers = Providers::open(root, Arc::new(MemoryVault::default())).unwrap();
    if let Some(hold) = hold {
        providers = providers.with_hold(hold);
    }
    let gateway = support::local_gateway(root, server.port()).with_providers(Arc::new(providers));
    let models = match format {
        ProviderFormat::Messages => MESSAGES_MODELS,
        _ => CHAT_MODELS,
    };
    provider.route("/v1/models", 200, models);
    let call = Call::ModelsProviderAdd(AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format,
        url: provider.url(),
        secret: ConnectionSecret::new(KEY),
    });
    assert!(matches!(
        gateway.answer(None, call).await.unwrap(),
        ModelsAnswer::Reply(Reply::Provider(_))
    ));
    gateway
}

fn app() -> Manifest {
    Manifest {
        id: APP.into(),
        name: "Notes".into(),
        version: "0.0.1".into(),
        icon: "note".into(),
        capabilities: Capabilities {
            models: Some(ModelAccess {
                any: true,
                remote: true,
                ..Default::default()
            }),
            ..Default::default()
        },
        schemas: vec![],
    }
}

fn hello(model: &str) -> StreamRequest {
    StreamRequest {
        project: None,
        model: Some(model.into()),
        messages: vec![Message::user("Say hello.")],
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_replys_usage_reaches_its_last_chunk_and_the_book_under_its_app() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    provider.route("/v1/chat/completions", 200, CHAT_WITH_USAGE);
    let gateway = gateway(dir.path(), &provider, ProviderFormat::Chat).await;

    let manifest = app();
    let call = Call::ModelsStream(hello("example/small"));
    let ModelsAnswer::Stream { model, start } =
        gateway.answer(Some(&manifest), call).await.unwrap()
    else {
        panic!("expected a stream");
    };
    assert_eq!(model, "example/small");
    let (outbox, mut rx) = Outbox::new(1 << 20);
    let (_cancel, cancelled) = tokio::sync::oneshot::channel();
    let task = start(7, outbox, cancelled);
    let (mut text, mut last) = (String::new(), None);
    while let Some(message) = test_support::bound::within("a chunk", rx.recv()).await {
        let ServerMessage::Event {
            event: Event::ModelChunk(chunk),
            ..
        } = message
        else {
            panic!("expected a chunk: {message:?}");
        };
        text.push_str(&chunk.text);
        if chunk.stop.is_some() {
            last = Some(chunk);
            break;
        }
    }
    test_support::bound::within("the stream's end", task)
        .await
        .unwrap();
    let last = last.expect("the stream ended with a stop");
    assert_eq!(text, "Hello");
    assert_eq!(last.stop, Some(StopReason::End));
    let usage = last.usage.expect("the provider's usage on the last chunk");
    assert_eq!((usage.input_tokens, usage.output_tokens), (11, 2));

    let book = gateway.remote_usage().unwrap();
    let spent = book.total(&UsageKey::app(APP));
    assert_eq!((spent.input_tokens, spent.output_tokens), (11, 2));
    let entries = book.entries();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(
        (entries[0].model.as_str(), entries[0].replies),
        ("example/small", 1)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_messages_replys_figures_are_taken_together_and_a_project_is_kept_apart() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let whole = format!("{MESSAGES_START}{MESSAGES_END}");
    provider.route("/v1/messages", 200, &whole);
    let gateway = gateway(dir.path(), &provider, ProviderFormat::Messages).await;

    let manifest = app();
    let caller = Caller::App {
        id: APP,
        capabilities: &manifest.capabilities,
    };
    let trip = UsageKey::app(APP).with_project("trip");
    for _ in 0..2 {
        let opened = gateway.chat_metered(caller, hello("example/m-large"), Some(trip.clone()));
        let (_, mut stream, tap) = opened.await.unwrap();
        while let Some(chunk) = stream.next().await {
            chunk.unwrap();
        }
        let spent = tap.spent().unwrap();
        assert_eq!((spent.input_tokens, spent.output_tokens), (3, 7));
    }
    let book = gateway.remote_usage().unwrap();
    let spent = book.total(&trip);
    assert_eq!((spent.input_tokens, spent.output_tokens), (6, 14));
    assert_eq!(book.total(&UsageKey::app(APP)).input_tokens, 0);
    assert_eq!(book.entries()[0].replies, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_the_switch_ends_counts_what_was_reported_and_the_book_outlives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    // The start of a reply, with its input tokens, then nothing.
    provider.script("/v1/messages", &[Answer::Quiet(MESSAGES_START.to_string())]);
    let gateway = gateway(dir.path(), &provider, ProviderFormat::Messages).await;

    let (_, mut stream) = gateway
        .chat(Caller::Shell, hello("example/m-large"))
        .await
        .unwrap();
    let first = test_support::bound::within("the first piece", stream.next()).await;
    assert_eq!(first.unwrap().unwrap().delta, "Hello");
    gateway.set_remote_models(false);
    let ended = stream.next().await.expect("the stream says why it ended");
    assert!(ended.unwrap_err().to_string().contains(REMOTE_ENDED));
    drop(stream);

    let shell = UsageKey::app(gateway::remote_usage::SHELL_APP);
    let book = gateway.remote_usage().unwrap();
    assert_eq!(book.total(&shell).input_tokens, 3);

    // Written on a blocking thread after the reply; written now, to read.
    book.flush();
    let file = std::fs::read_to_string(dir.path().join(USAGE_FILE)).unwrap();
    assert!(!file.contains(KEY), "{file}");
    let again = Providers::open(dir.path(), Arc::new(MemoryVault::default())).unwrap();
    assert_eq!(again.usage().total(&shell).input_tokens, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_reply_cut_after_its_finish_reason_is_still_whole() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let unclosed = CHAT_WITH_USAGE.trim_end_matches("data: [DONE]\n\n");
    let unclosed = format!("{CHAT_START}{unclosed}");
    provider.script("/v1/chat/completions", &[Answer::Cut(unclosed)]);
    let gateway = gateway(dir.path(), &provider, ProviderFormat::Chat).await;

    let (_, mut stream, tap) = gateway
        .chat_metered(Caller::Shell, hello("example/small"), None)
        .await
        .unwrap();
    let mut text = String::new();
    let mut finished = false;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.delta);
        finished |= chunk.finish_reason.is_some();
    }
    assert_eq!(text, "HelHello");
    assert!(finished);
    assert_eq!(tap.spent().unwrap().input_tokens, 11);
    // Counted to no one: the caller asked for no key.
    assert!(gateway.remote_usage().unwrap().entries().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_count_recorded_just_before_the_shutdown_is_on_disk_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let gateway = gateway(dir.path(), &provider, ProviderFormat::Chat).await;
    let book = gateway.remote_usage().unwrap();
    let spent = Spent {
        input_tokens: 5,
        output_tokens: 1,
        ..Spent::default()
    };
    // Its write is queued on a blocking thread; the shutdown writes it too.
    UsageBook::record(book, &UsageKey::app(APP), "example/small", spent);
    gateway.shutdown().await;

    let again = Providers::open(dir.path(), Arc::new(MemoryVault::default())).unwrap();
    let kept = again.usage().total(&UsageKey::app(APP));
    assert_eq!((kept.input_tokens, kept.output_tokens), (5, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_messages_replys_finish_is_handed_on_at_once_never_held() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    // Its stop, then nothing more: the connection is left open, so a held
    // finish would wait out the whole hour.
    let stop = MESSAGES_END.split("event: message_stop").next().unwrap();
    let open = format!("{MESSAGES_START}{stop}");
    provider.script("/v1/messages", &[Answer::Quiet(open)]);
    let hour = Some(Duration::from_secs(3600));
    let gateway = gateway_held(dir.path(), &provider, ProviderFormat::Messages, hour).await;

    let (_, mut stream) = gateway
        .chat(Caller::Shell, hello("example/m-large"))
        .await
        .unwrap();
    let first = test_support::bound::within("the first piece", stream.next()).await;
    assert_eq!(first.unwrap().unwrap().delta, "Hello");
    // An upper bound only: a held finish would come after an hour.
    let finish = test_support::bound::within("the finish", stream.next()).await;
    let finish = finish.expect("a finish").unwrap();
    assert_eq!(finish.finish_reason.as_deref(), Some("stop"));
}
