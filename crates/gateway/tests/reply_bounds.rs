// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A model reply larger than the engine accepts ends with the bound's
//! error, and nothing past the bound is handed on: too much text, too
//! many tool calls, a tool call's arguments or name too long, an event
//! line or an event too long. Against a scripted provider, and a scripted
//! local model server with a stand-in worker program.

mod support;

use std::path::Path;
use std::sync::Arc;

use broker::Models;
use capsule_core::{RamDenial, RamGate};
use futures_util::StreamExt;
use gateway::providers::Providers;
use gateway::reply_bounds::{
    is_over, ARGUMENT_BYTES, EVENT_BYTES, LINE_BYTES, REPLY_BYTES, TOOL_CALLS, TOOL_NAME_BYTES,
};
use gateway::Gateway;
use isonomic_model_library::Manifest as Library;
use isonomic_proto::auth::Caller;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::models::{Message, StreamRequest};
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::Call;
use test_support::model_server::ScriptedModelServer;
use test_support::provider::{Answer, ScriptedProvider, CHAT_MODELS};
use vault::MemoryVault;

struct Admit;

impl RamGate for Admit {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

/// A gateway with the scripted provider connected as `example`, its
/// chat answered with `reply` and the connection then closed.
async fn remote(dir: &Path, provider: &ScriptedProvider, reply: String) -> Gateway {
    let providers = Providers::open(dir, Arc::new(MemoryVault::default())).unwrap();
    let gateway = Gateway::new(
        Library::builtin(),
        dir.join("models"),
        None,
        Arc::new(Admit),
        false,
    )
    .with_providers(Arc::new(providers));
    provider.route("/v1/models", 200, CHAT_MODELS);
    provider.script("/v1/chat/completions", &[Answer::Cut(reply)]);
    let call = Call::ModelsProviderAdd(AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format: ProviderFormat::Chat,
        url: provider.url(),
        secret: ConnectionSecret::new("test-key"),
    });
    gateway.answer(None, call).await.unwrap();
    gateway
}

fn hello(model: Option<&str>) -> StreamRequest {
    StreamRequest {
        project: None,
        model: model.map(str::to_string),
        messages: vec![Message::user("hi")],
        ..Default::default()
    }
}

/// One chat-format event with this delta.
fn event(delta: serde_json::Value) -> String {
    let chunk =
        serde_json::json!({"id": "c", "model": "small", "choices": [{"index": 0, "delta": delta}]});
    format!("data: {chunk}\n\n")
}

fn text(text: &str) -> String {
    event(serde_json::json!({"content": text}))
}

fn call(index: usize, name: Option<&str>, arguments: &str) -> String {
    let mut function = serde_json::json!({"arguments": arguments});
    if let Some(name) = name {
        function["name"] = name.into();
    }
    let call = serde_json::json!({"index": index, "id": format!("call_{index}"), "type": "function", "function": function});
    event(serde_json::json!({"tool_calls": [call]}))
}

const FINISH: &str = "data: {\"id\":\"c\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

/// What a reply handed on before it ended: text bytes, tool-call
/// fragments' bytes and indices, and the error that ended it.
#[derive(Default, Debug)]
struct Read {
    text: usize,
    arguments: usize,
    highest_call: Option<u32>,
    finished: bool,
    error: Option<String>,
}

async fn read(gateway: &Gateway, model: Option<&str>) -> Read {
    let (_, mut stream) = gateway.chat(Caller::Shell, hello(model)).await.unwrap();
    let mut read = Read::default();
    while let Some(item) = stream.next().await {
        assert!(read.error.is_none(), "nothing follows the error");
        match item {
            Ok(chunk) => {
                read.text += chunk.delta.len();
                read.finished |= chunk.finish_reason.is_some();
                for call in chunk.tool_calls {
                    read.arguments += call.arguments.len();
                    read.highest_call = read.highest_call.max(Some(call.index));
                }
            }
            Err(error) => {
                assert!(is_over(&error), "not a bound's error: {error}");
                read.error = Some(error.to_string());
            }
        }
    }
    read
}

async fn remote_read(reply: String) -> Read {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let gateway = remote(dir.path(), &provider, reply).await;
    read(&gateway, Some("example/small")).await
}

fn ended_by(read: &Read, words: &str) {
    let error = read.error.as_deref().expect("the reply ends with an error");
    assert!(error.contains(words), "{error}");
    assert!(!read.finished, "a reply past a bound looked whole");
}

#[tokio::test]
async fn too_much_text_ends_the_reply_at_the_bound() {
    let piece = "a".repeat(256 << 10);
    let pieces = REPLY_BYTES / piece.len() + 2;
    let reply: String = (0..pieces).map(|_| text(&piece)).collect::<String>() + FINISH;
    let read = remote_read(reply).await;
    ended_by(&read, "too much text");
    assert!(read.text <= REPLY_BYTES, "{} bytes handed on", read.text);
}

#[tokio::test]
async fn too_many_tool_calls_end_the_reply() {
    let reply: String = (0..TOOL_CALLS + 5)
        .map(|i| call(i, Some("lookup"), "{}"))
        .collect::<String>()
        + FINISH;
    let read = remote_read(reply).await;
    ended_by(&read, "too many tool calls");
    assert!(read.highest_call < Some(TOOL_CALLS as u32), "{read:?}");
}

#[tokio::test]
async fn arguments_or_a_name_too_long_end_the_reply() {
    let piece = "x".repeat(64 << 10);
    let mut reply = call(0, Some("lookup"), "");
    for _ in 0..ARGUMENT_BYTES / piece.len() + 2 {
        reply += &call(0, None, &piece);
    }
    let read = remote_read(reply + FINISH).await;
    ended_by(&read, "arguments are too long");
    assert!(read.arguments <= ARGUMENT_BYTES, "{read:?}");

    let name = "n".repeat(TOOL_NAME_BYTES + 1);
    let read = remote_read(call(0, Some(&name), "{}") + FINISH).await;
    ended_by(&read, "name is too long");
    assert_eq!(read.highest_call, None);
}

#[tokio::test]
async fn a_giant_line_or_event_ends_the_reply() {
    // One line with no end, longer than a line may be.
    let line = format!("data: {}", "a".repeat(LINE_BYTES + 16));
    let read = remote_read(line).await;
    ended_by(&read, "event line is too long");

    // Lines of a fair size that make one event too long.
    let line = format!("data: {}\n", "b".repeat(LINE_BYTES / 2));
    let lines = EVENT_BYTES / (LINE_BYTES / 2) + 2;
    let read = remote_read(line.repeat(lines) + "\n" + FINISH).await;
    ended_by(&read, "an event is too long");
}

#[tokio::test]
async fn a_reply_within_every_bound_is_whole() {
    let reply = text("Hello") + &call(0, Some("lookup"), "{\"q\":\"tea\"}") + FINISH;
    let read = remote_read(reply).await;
    assert_eq!(read.error, None);
    assert!(read.finished);
    assert_eq!((read.text, read.highest_call), (5, Some(0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_models_reply_is_held_to_the_same_bounds() {
    let reply: String = (0..TOOL_CALLS + 5)
        .map(|i| call(i, Some("lookup"), "{}"))
        .collect::<String>()
        + FINISH;
    let server = ScriptedModelServer::start(&[&reply]);
    let dir = tempfile::tempdir().unwrap();
    let gateway = support::local_gateway(dir.path(), server.port());
    let read = read(&gateway, None).await;
    ended_by(&read, "too many tool calls");
    assert!(read.highest_call < Some(TOOL_CALLS as u32), "{read:?}");
}
