// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Remote model providers in the gateway, against a scripted provider on
//! loopback: no network, no real provider, no real key store. A provider
//! is connected with a key, its models are listed as remote, a chat runs
//! on one in both wire formats, and the key is never written or answered.

use std::path::Path;
use std::sync::{Arc, Mutex};

use broker::models::ModelsAnswer;
use broker::Models;
use capsule_core::{RamDenial, RamGate};
use futures_util::StreamExt;
use gateway::providers::Providers;
use gateway::Gateway;
use isonomic_model_library::Manifest as Library;
use isonomic_proto::auth::Caller;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::manifest::ModelAccess;
use isonomic_proto::models::{Message, StreamRequest};
use isonomic_proto::providers::{
    AddProvider, ModelProvider, ProviderFormat, ProviderState, RemoveProvider,
};
use isonomic_proto::{Call, Capabilities, ErrorCode, Manifest, ModelInfo, Reply, WireError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use vault::{MemoryVault, Vault};

const KEY: &str = "test-key-7f3a-do-not-print";

const CHAT_MODELS: &str = r#"{"object":"list","data":[{"id":"vendor/large","name":"Large","context_length":200000},{"id":"small"}]}"#;
const CHAT_REPLY: &str = "data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"}}]}\n\n\
data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"}}]}\n\n\
data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";
const MESSAGES_MODELS: &str =
    r#"{"data":[{"type":"model","id":"m-large","display_name":"M Large"}],"has_more":false}"#;
const MESSAGES_REPLY: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"m-large\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n\
event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":2}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

/// One request the scripted provider received: its first line, its
/// headers in lowercase, and its body.
#[derive(Clone, Debug)]
struct Seen {
    line: String,
    headers: String,
    body: String,
}

/// A provider on loopback that answers each path with a scripted status
/// and body, and records what it was sent.
struct Provider {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    routes: Arc<Mutex<Vec<(String, u16, String)>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Provider {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let routes: Arc<Mutex<Vec<(String, u16, String)>>> = Arc::default();
        let (record, script) = (Arc::clone(&seen), Arc::clone(&routes));
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (record, script) = (Arc::clone(&record), Arc::clone(&script));
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head, body) = loop {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        buffer.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buffer).to_string();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            if n == 0 {
                                return;
                            }
                            continue;
                        };
                        let head = head.to_lowercase();
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if body.len() >= length || n == 0 {
                            break (head, body.to_string());
                        }
                    };
                    let line = head.lines().next().unwrap_or_default().to_string();
                    let path = line.split(' ').nth(1).unwrap_or_default().to_string();
                    let path = path.split('?').next().unwrap_or_default().to_string();
                    record.lock().unwrap().push(Seen {
                        line,
                        headers: head,
                        body,
                    });
                    let found = script.lock().unwrap().iter().find(|r| r.0 == path).cloned();
                    let (status, body) = match found {
                        Some((_, status, body)) => (status, body),
                        None => (404, r#"{"error":{"message":"no such path"}}"#.to_string()),
                    };
                    let kind = match body.starts_with('{') {
                        true => "application/json",
                        false => "text/event-stream",
                    };
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self {
            port,
            seen,
            routes,
            task,
        }
    }

    fn route(&self, path: &str, status: u16, body: &str) {
        let mut routes = self.routes.lock().unwrap();
        routes.retain(|r| r.0 != path);
        routes.push((path.to_string(), status, body.to_string()));
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    fn seen(&self, method_and_path: &str) -> Vec<Seen> {
        let seen = self.seen.lock().unwrap();
        let wanted = method_and_path.to_lowercase();
        seen.iter()
            .filter(|s| s.line.starts_with(&wanted))
            .cloned()
            .collect()
    }
}

struct Admit;

impl RamGate for Admit {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

fn gateway(dir: &Path, keys: Arc<dyn Vault>) -> Gateway {
    let providers = Providers::open(dir, keys).unwrap();
    Gateway::new(
        Library::builtin(),
        dir.join("models"),
        None,
        Arc::new(Admit),
        false,
    )
    .with_providers(Arc::new(providers))
}

fn add(provider: &Provider, format: ProviderFormat, key: Option<&str>) -> Call {
    Call::ModelsProviderAdd(AddProvider {
        name: "Example Models".into(),
        key: key.map(str::to_string),
        format,
        url: provider.url(),
        secret: ConnectionSecret::new(KEY),
    })
}

async fn reply(gateway: &Gateway, app: Option<&Manifest>, call: Call) -> Result<Reply, WireError> {
    match gateway.answer(app, call).await? {
        ModelsAnswer::Reply(reply) => Ok(reply),
        _ => panic!("expected a plain reply"),
    }
}

async fn added(gateway: &Gateway, call: Call) -> ModelProvider {
    match reply(gateway, None, call).await.unwrap() {
        Reply::Provider(provider) => provider,
        other => panic!("expected a provider, got {other:?}"),
    }
}

async fn listed(gateway: &Gateway, app: Option<&Manifest>) -> Vec<ModelInfo> {
    match reply(gateway, app, Call::ModelsList).await.unwrap() {
        Reply::Models(models) => models,
        other => panic!("expected models, got {other:?}"),
    }
}

fn app(remote: bool) -> Manifest {
    Manifest {
        id: "com.isonomic.hello".into(),
        name: "Hello".into(),
        version: "0.0.1".into(),
        icon: "hand".into(),
        capabilities: Capabilities {
            models: Some(ModelAccess {
                any: true,
                remote,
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
        messages: vec![Message::system("Be brief."), Message::user("Say hello.")],
        tools: Vec::new(),
        temperature: None,
        max_tokens: Some(32),
        reasoning: None,
    }
}

/// The reply's text and its finish reason.
async fn said(gateway: &Gateway, caller: Caller<'_>, model: &str) -> (String, Option<String>) {
    let (id, mut stream) = gateway.chat(caller, hello(model)).await.unwrap();
    assert_eq!(id, model);
    let (mut text, mut finish) = (String::new(), None);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.delta);
        finish = chunk.finish_reason.or(finish);
    }
    (text, finish)
}

#[tokio::test]
async fn a_chat_format_provider_is_connected_listed_and_used() {
    let provider = Provider::start().await;
    provider.route("/v1/models", 200, CHAT_MODELS);
    provider.route("/v1/chat/completions", 200, CHAT_REPLY);
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryVault::default());
    let gateway = gateway(dir.path(), keys.clone());

    let connected = added(
        &gateway,
        add(&provider, ProviderFormat::Chat, Some("example")),
    )
    .await;
    assert_eq!(connected.id, "example");
    assert_eq!(connected.state, ProviderState::Ready);
    assert_eq!(connected.models, 2);

    // The key went to the provider as a bearer token, and nowhere else: not
    // into the answer, not into the file.
    let listing = provider.seen("GET /v1/models");
    assert!(listing[0]
        .headers
        .contains(&format!("authorization: bearer {KEY}")));
    assert!(!serde_json::to_string(&connected).unwrap().contains(KEY));
    let file = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(!file.contains(KEY), "{file}");
    assert_eq!(
        keys.get("provider:example").unwrap().as_deref(),
        Some(KEY.as_bytes())
    );

    // Its models are remote, under the provider's id; an app sees them
    // only when its manifest allows remote models.
    let models = listed(&gateway, None).await;
    let large = models.iter().find(|m| m.id == "example/vendor/large");
    let large = large.expect("the provider's model is listed");
    assert!(large.remote);
    assert_eq!(large.name, "Large");
    assert_eq!(large.context_length, Some(200_000));
    assert!(listed(&gateway, Some(&app(true)))
        .await
        .iter()
        .any(|m| m.remote));
    assert!(listed(&gateway, Some(&app(false)))
        .await
        .iter()
        .all(|m| !m.remote));
    let call = Call::ModelsInfo {
        model: "example/small".into(),
    };
    assert!(matches!(
        reply(&gateway, None, call).await.unwrap(),
        Reply::Model(detail) if detail.info.remote && detail.size_bytes.is_none()
    ));

    // A chat runs on it, named to the provider by its own id.
    let (text, finish) = said(&gateway, Caller::Shell, "example/small").await;
    assert_eq!((text.as_str(), finish.as_deref()), ("Hello", Some("stop")));
    let sent = &provider.seen("POST /v1/chat/completions")[0];
    let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(body["model"], "small");
    assert_eq!(body["stream"], true);
    assert!(sent
        .headers
        .contains(&format!("authorization: bearer {KEY}")));

    // Sessions follow the same rule as streams.
    assert_eq!(
        gateway
            .check_session_model(Some(&app(true)), "example/small")
            .unwrap(),
        "example/small"
    );
    // An app without remote models is answered as if there were none.
    let refused = gateway.check_session_model(Some(&app(false)), "example/small");
    assert_eq!(refused.unwrap_err().code, ErrorCode::UnknownModel);
    let manifest = app(false);
    let denied = gateway
        .chat(
            Caller::App {
                id: &manifest.id,
                capabilities: &manifest.capabilities,
            },
            hello("example/small"),
        )
        .await;
    assert_eq!(denied.err().unwrap().code, ErrorCode::UnknownModel);
}

#[tokio::test]
async fn a_messages_format_provider_is_called_with_its_key_header() {
    let provider = Provider::start().await;
    provider.route("/v1/models", 200, MESSAGES_MODELS);
    provider.route("/v1/messages", 200, MESSAGES_REPLY);
    let dir = tempfile::tempdir().unwrap();
    let gateway = gateway(dir.path(), Arc::new(MemoryVault::default()));
    let connected = added(&gateway, add(&provider, ProviderFormat::Messages, None)).await;
    assert_eq!(connected.id, "example-models");
    let models = listed(&gateway, None).await;
    assert!(models
        .iter()
        .any(|m| m.id == "example-models/m-large" && m.name == "M Large"));

    let (text, finish) = said(&gateway, Caller::Shell, "example-models/m-large").await;
    assert_eq!((text.as_str(), finish.as_deref()), ("Hello", Some("stop")));
    let sent = &provider.seen("POST /v1/messages")[0];
    assert!(sent.headers.contains(&format!("x-api-key: {KEY}")));
    assert!(!sent.headers.contains("authorization:"));
    let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(body["model"], "m-large");
    assert_eq!(body["system"], "Be brief.");
    assert_eq!(body["max_tokens"], 32);
}

#[tokio::test]
async fn a_refused_key_keeps_nothing_and_never_quotes_the_key() {
    let provider = Provider::start().await;
    let quoting =
        format!(r#"{{"error":{{"message":"bad key {KEY}","type":"invalid_request_error"}}}}"#);
    provider.route("/v1/models", 400, &quoting);
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryVault::default());
    let gateway = gateway(dir.path(), keys.clone());

    let error = reply(&gateway, None, add(&provider, ProviderFormat::Chat, None)).await;
    let error = error.unwrap_err();
    assert_eq!(error.code, ErrorCode::ProviderRefused);
    assert!(!error.message.contains(KEY), "{}", error.message);

    provider.route(
        "/v1/models",
        401,
        r#"{"error":{"message":"no","type":"authentication_error"}}"#,
    );
    let error = reply(&gateway, None, add(&provider, ProviderFormat::Chat, None)).await;
    assert_eq!(
        error.unwrap_err().message,
        "The provider did not accept this key."
    );

    assert!(keys.get("provider:example-models").unwrap().is_none());
    assert!(!dir.path().join("providers.json").exists());
    assert!(matches!(
        reply(&gateway, None, Call::ModelsProviders(Default::default())).await.unwrap(),
        Reply::Providers(list) if list.is_empty()
    ));

    // An app never reaches the calls, whatever its capabilities.
    let manifest = app(true);
    let denied = reply(
        &gateway,
        Some(&manifest),
        add(&provider, ProviderFormat::Chat, None),
    )
    .await;
    assert_eq!(denied.unwrap_err().code, ErrorCode::CapabilityDenied);
}

#[tokio::test]
async fn a_provider_outlives_the_engine_and_removing_it_forgets_the_key() {
    let provider = Provider::start().await;
    provider.route("/v1/models", 200, CHAT_MODELS);
    provider.route("/v1/chat/completions", 200, CHAT_REPLY);
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryVault::default());
    {
        let first = gateway(dir.path(), keys.clone());
        added(
            &first,
            add(&provider, ProviderFormat::Chat, Some("example")),
        )
        .await;
    }

    // A new engine on the same folder and key store: the models are there
    // before anything is asked of the provider, and still there when it
    // cannot be reached, with the reason shown.
    let again = gateway(dir.path(), keys.clone());
    assert!(listed(&again, None)
        .await
        .iter()
        .any(|m| m.id == "example/small"));
    provider.route("/v1/models", 503, r#"{"error":{"message":"down"}}"#);
    again.refresh_providers().await;
    let Reply::Providers(list) = reply(&again, None, Call::ModelsProviders(Default::default()))
        .await
        .unwrap()
    else {
        panic!("expected providers");
    };
    assert_eq!(list[0].state, ProviderState::Failed);
    assert!(list[0].error.is_some());
    assert_eq!(list[0].models, 2);
    // A reply that says why it stopped is whole without a closing frame.
    let unclosed = CHAT_REPLY.replace("data: [DONE]\n\n", "");
    provider.route("/v1/chat/completions", 200, &unclosed);
    let (text, finish) = said(&again, Caller::Shell, "example/small").await;
    assert_eq!((text.as_str(), finish.as_deref()), ("Hello", Some("stop")));

    let remove = || {
        Call::ModelsProviderRemove(RemoveProvider {
            id: "example".into(),
        })
    };
    assert_eq!(reply(&again, None, remove()).await.unwrap(), Reply::Done {});
    assert!(keys.get("provider:example").unwrap().is_none());
    assert!(listed(&again, None).await.iter().all(|m| !m.remote));
    let gone = again.chat(Caller::Shell, hello("example/small")).await;
    assert_eq!(gone.err().unwrap().code, ErrorCode::UnknownModel);
    let twice = reply(&again, None, remove()).await;
    assert_eq!(twice.unwrap_err().code, ErrorCode::ProviderNotFound);
}

#[tokio::test]
async fn a_provider_error_in_a_chat_is_plain_words_without_the_key() {
    let provider = Provider::start().await;
    provider.route("/v1/models", 200, CHAT_MODELS);
    let quoting = format!(
        r#"{{"error":{{"message":"quota used up for {KEY}","type":"insufficient_quota"}}}}"#
    );
    provider.route("/v1/chat/completions", 429, &quoting);
    let dir = tempfile::tempdir().unwrap();
    let gateway = gateway(dir.path(), Arc::new(MemoryVault::default()));
    added(
        &gateway,
        add(&provider, ProviderFormat::Chat, Some("example")),
    )
    .await;
    let error = gateway.chat(Caller::Shell, hello("example/small")).await;
    let error = error.err().unwrap();
    assert_eq!(error.code, ErrorCode::ModelUnavailable);
    assert!(!error.message.contains(KEY), "{}", error.message);
}
