// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sessions on a connected provider's model, against a scripted provider:
//!
//! - the model client resolves a remote id, reports the remote limits,
//!   and brings the provider's tool calls back whole;
//! - a session picked onto a remote model runs its turn on the provider;
//! - the remote-model rule holds at every turn: once the app's manifest
//!   no longer allows remote models, the sessions it already has get no
//!   further turn on one, from the app or from the window;
//! - the rule refuses what it cannot decide: a provider disconnected and
//!   connected again, an app the window cannot look up, a session the
//!   caller cannot open.

mod support;

use std::sync::Arc;
use std::time::Duration;

use agents::{deps::EngineLocale, EngineScopes, GatewayModel, Parts, SqliteSessionStore};
use broker::models::ModelsAnswer;
use broker::{Apps, Blobs, Events, Models, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use gateway::providers::Providers;
use gateway::Gateway;
use harness_core::future::BoxStream;
use harness_core::ErrorInfo;
use harness_host::{CancelToken, ModelClient};
use harness_log::{ModelEvent, ModelRequest, ModelStop};
use isonomic_client::{unix_connector, AppClient, Client, ClientError, Options, SessionUpdate};
use isonomic_inference_testkit::{write_script, FakeModelServer};
use isonomic_proto::agents::{CreateSession, SessionId};
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::manifest::{AgentsAccess, ModelAccess};
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use isonomic_proto::{Call, Capabilities, ErrorCode, Manifest, Reply};
use registry::GrantStore;
use support::{catalogue, Open, PlainReplies};
use test_support::provider::{ScriptedProvider, CHAT_END, CHAT_MODELS, CHAT_START, CHAT_TOOL_CALL};
use vault::MemoryVault;

const KEY: &str = "test-key-a4e1-do-not-print";
const CHATS: &str = "POST /v1/chat/completions";

/// A gateway on `root` with the scripted provider connected as `example`,
/// and the local catalogue's model served on `port`.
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
    let gateway = Arc::new(gateway);
    connect(&gateway, provider).await;
    gateway
}

/// Connect the scripted provider; the first one is `example`.
async fn connect(gateway: &Gateway, provider: &ScriptedProvider) {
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
}

type ModelEvents = BoxStream<'static, Result<ModelEvent, ErrorInfo>>;

/// A model request's events, read to the end.
async fn events(mut stream: ModelEvents) -> Vec<Result<ModelEvent, ErrorInfo>> {
    let mut seen = Vec::new();
    loop {
        let next = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx));
        let next = tokio::time::timeout(Duration::from_secs(30), next).await;
        match next.expect("the reply") {
            Some(item) => seen.push(item),
            None => return seen,
        }
    }
}

fn request(model: &str) -> ModelRequest {
    serde_json::from_value(serde_json::json!({
        "model": model,
        "params": {"max_output_tokens": 256, "reasoning": "off"},
        "system": "Use the tools.",
        "messages": [{"role": "user", "content": [{"type": "text", "text": "Which tea?"}]}],
        "tools": [{"name": "lookup", "description": "Look something up.",
                   "input_schema": {"type": "object", "properties": {"q": {"type": "string"}}},
                   "kind": "engine", "concurrency": "parallel"}]
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_model_resolves_reports_its_limits_and_calls_tools() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let local = FakeModelServer::start().await;
    let gateway = gateway(dir.path(), &provider, local.port()).await;
    let model = GatewayModel::new(gateway);

    // The provider's own window where it gives one, the engine's default
    // where it does not; never a continued assistant message.
    let large = model.caps("example/vendor/large");
    assert_eq!(large.context_tokens, 200_000);
    assert!(large.tools && !large.prefill);
    let small = model.caps(" example/small ");
    assert_eq!(small.context_tokens, u64::from(gateway::REMOTE_CONTEXT));
    assert!(small.tools && !small.prefill);
    // A local model's limits are its own.
    assert_eq!(model.caps("local:default").context_tokens, 4096);

    // The provider's tool call, sent in two pieces, comes back whole.
    provider.route("/v1/chat/completions", 200, CHAT_TOOL_CALL);
    let seen = events(model.stream(request("example/small"), CancelToken::default())).await;
    let seen: Vec<ModelEvent> = seen.into_iter().map(|e| e.unwrap()).collect();
    let calls: Vec<_> = seen
        .iter()
        .filter_map(|e| match e {
            ModelEvent::ToolCall { tool, input } => Some((tool.as_str(), input.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(calls, [("lookup", r#"{"q":"tea"}"#)]);
    let stop = ModelStop::ToolUse;
    assert!(
        matches!(seen.last(), Some(ModelEvent::Done { stop: s, .. }) if *s == stop),
        "{seen:?}"
    );
    // It was asked under the provider's own id, with the tool offered,
    // and the local model server was not asked at all.
    let sent = provider.seen(CHATS);
    let body: serde_json::Value = serde_json::from_str(&sent[0].body).unwrap();
    assert_eq!(body["model"], "small");
    assert_eq!(body["tools"][0]["function"]["name"], "lookup");
    assert!(local.requests_to(CHATS).is_empty());

    // `local:` never names a remote model, and an unknown provider's
    // model is unknown: each fails with a reason, and nothing is sent.
    for name in ["local:example/small", "other/small"] {
        let seen = events(model.stream(request(name), CancelToken::default())).await;
        let error = seen[0].as_ref().expect_err("an unknown model");
        assert_eq!(error.code, "unknown_model", "{name}");
    }
    assert_eq!(provider.seen(CHATS).len(), 1);
}

fn chat_manifest(remote: bool) -> Manifest {
    Manifest {
        id: "com.isonomic.chat".into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "message-circle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess::default()),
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

struct Rig {
    _dir: tempfile::TempDir,
    _local: FakeModelServer,
    provider: ScriptedProvider,
    gateway: Arc<Gateway>,
    store: Arc<SqliteSessionStore>,
    host: harness_host::Host,
    shell: Client,
    chat: AppClient,
}

/// The engine with the provider connected and Chat allowed remote models.
async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let provider = ScriptedProvider::start();
    let local = FakeModelServer::start().await;
    let gateway = gateway(dir.path(), &provider, local.port()).await;
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([3; 32]),
    ));
    let store = Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap());
    let served = agents::start(Parts {
        store: store.clone(),
        scopes: Arc::new(EngineScopes::new(Arc::clone(&apps), Arc::new(SystemClock))),
        model: Arc::new(PlainReplies(GatewayModel::new(Arc::clone(&gateway)))),
        locale: EngineLocale {
            zone: "UTC".into(),
            offset_minutes: 0,
            language: "en".into(),
        },
        profile: Profile::Standard,
        engine_tools: false,
        gateway: Some(Arc::clone(&gateway)),
        connections: None,
        commands: None,
    })
    .await
    .unwrap();
    let host = served.host().clone();
    let services = Services {
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(served),
        models: gateway.clone(),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    };
    let system = StackSystem::new(
        Arc::new(supervisor::Stack::new(None)),
        None,
        Arc::new(FixedHardware::with_total(16 << 30)),
        Profile::Standard,
    );
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    tokio::spawn(broker::serve(bound, system, Arc::new(services)));
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    let chat = shell.scoped(shell.grant(chat_manifest(true)).await.unwrap());
    Rig {
        _dir: dir,
        _local: local,
        provider,
        gateway,
        store,
        host,
        shell,
        chat,
    }
}

fn create(model: &str) -> CreateSession {
    CreateSession {
        preset: serde_json::from_value(serde_json::json!("chat")).unwrap(),
        title: None,
        location_opt_in: false,
        model: Some(model.to_string()),
        ..CreateSession::new("chat")
    }
}

/// Send a prompt as Chat and return the `turn.end` of the session's
/// `nth` turn, which is the one the prompt starts.
async fn turn(rig: &Rig, session: &SessionId, prompt: &str, nth: usize) -> serde_json::Value {
    let mut stream = rig.chat.agents().subscribe(session, 0).await.unwrap();
    rig.chat.agents().send_text(session, prompt).await.unwrap();
    let mut ended = 0;
    loop {
        let next = tokio::time::timeout(Duration::from_secs(30), stream.next()).await;
        if let SessionUpdate::Event(e) = next.expect("no update within 30 s").expect("stream ended")
        {
            let value = serde_json::to_value(&*e).unwrap();
            ended += usize::from(value["type"] == "turn.end");
            if ended == nth {
                return value;
            }
        }
    }
}

fn code<T>(result: Result<T, ClientError>) -> ErrorCode {
    match result {
        Err(ClientError::Engine(e)) => e.code,
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("expected a refusal"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_runs_on_a_remote_model_while_its_app_may_use_one() {
    let rig = rig().await;
    rig.provider.route(
        "/v1/chat/completions",
        200,
        &format!("{CHAT_START}{CHAT_END}"),
    );
    let agents = rig.chat.agents();
    let session = agents.create_with(create("example/small")).await.unwrap();

    // A whole turn, on the provider, under its own id for the model.
    let end = turn(&rig, &session, "Say hello", 1).await;
    assert_eq!(end["stop"], "done", "{end}");
    let asked = rig.provider.seen(CHATS);
    let reply = asked.iter().find(|r| r.body.contains("Say hello")).unwrap();
    let body: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["model"], "small");
    assert!(reply
        .headers
        .contains(&format!("authorization: bearer {KEY}")));

    // Chat's manifest loses remote models: the session it already has
    // gets no further turn, from Chat or from the window, and a new one
    // cannot be made. No refused prompt reaches the provider.
    rig.shell.grant(chat_manifest(false)).await.unwrap();
    assert_eq!(
        code(agents.send_text(&session, "Say more").await),
        ErrorCode::UnknownModel
    );
    assert_eq!(
        code(agents.continue_reply(&session).await),
        ErrorCode::UnknownModel
    );
    assert_eq!(
        code(rig.shell.agents().send_text(&session, "Say more").await),
        ErrorCode::UnknownModel
    );
    assert_eq!(
        code(agents.create_with(create("example/small")).await),
        ErrorCode::UnknownModel
    );
    let asked = rig.provider.seen(CHATS);
    assert!(asked.iter().all(|r| !r.body.contains("Say more")));
    // Its sessions on local models go on as before.
    let local = agents.create("chat").await.unwrap();
    agents.send_text(&local, "Say hello").await.unwrap();

    // Allowed again, the same session goes on.
    rig.shell.grant(chat_manifest(true)).await.unwrap();
    let end = turn(&rig, &session, "Say it again", 2).await;
    assert_eq!(end["stop"], "done", "{end}");
}

/// Send and continue as Chat, and send from the window: all refused.
async fn assert_no_turn(rig: &Rig, session: &SessionId) {
    let agents = rig.chat.agents();
    let sent = agents.send_text(session, "Say more").await;
    assert_eq!(code(sent), ErrorCode::UnknownModel);
    let continued = agents.continue_reply(session).await;
    assert_eq!(code(continued), ErrorCode::UnknownModel);
    let window = rig.shell.agents().send_text(session, "Say more").await;
    assert_eq!(code(window), ErrorCode::UnknownModel);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_disconnected_and_connected_again_opens_no_gap() {
    let rig = rig().await;
    let route = "/v1/chat/completions";
    rig.provider
        .route(route, 200, &format!("{CHAT_START}{CHAT_END}"));
    let agents = rig.chat.agents();
    let session = agents.create_with(create("example/small")).await.unwrap();

    // The provider is gone and Chat's manifest loses remote models: the
    // session's model is no longer listed, and is still a remote one.
    rig.gateway.providers().unwrap().remove("example").unwrap();
    assert!(rig.gateway.remote_info("example/small").is_none());
    assert!(rig.gateway.may_be_remote("example/small"));
    rig.shell.grant(chat_manifest(false)).await.unwrap();
    assert_no_turn(&rig, &session).await;

    // Connected again under the same id: refused as before, and nothing
    // was sent to it.
    connect(&rig.gateway, &rig.provider).await;
    assert!(rig.gateway.remote_info("example/small").is_some());
    assert_no_turn(&rig, &session).await;
    assert!(rig.provider.seen(CHATS).is_empty());

    // Local names are never taken for remote ones.
    for local in ["local:default", "local:a/b", "small", "default"] {
        assert!(!rig.gateway.may_be_remote(local), "{local}");
    }
    // Allowed again, the session goes on.
    rig.shell.grant(chat_manifest(true)).await.unwrap();
    let end = turn(&rig, &session, "Say it again", 1).await;
    assert_eq!(end["stop"], "done", "{end}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_rule_cannot_decide_is_refused() {
    let rig = rig().await;
    let agents = rig.chat.agents();
    let session = agents.create_with(create("example/small")).await.unwrap();

    // The window, with no way to look up the app that owns the session.
    let gateway = Some(rig.gateway.clone());
    let blind = agents::EngineAgents::new(rig.host.clone(), rig.store.clone(), gateway);
    let call = Call::SessionsContinue(isonomic_proto::agents::SessionRef {
        session: session.clone(),
    });
    let answer = broker::Agents::answer(&blind, None, call).await;
    assert_eq!(answer.err().map(|e| e.code), Some(ErrorCode::UnknownModel));

    // A session the caller cannot open: the host's own answer, no turn.
    let mut other = chat_manifest(false);
    other.id = "com.isonomic.notes".into();
    let notes = rig.shell.scoped(rig.shell.grant(other).await.unwrap());
    let sent = notes.agents().send_text(&session, "Say more").await;
    assert_eq!(code(sent), ErrorCode::NotFound);
    assert!(rig.provider.seen(CHATS).is_empty());
}

/// An app's own preset whose reply model the manifest allows but the
/// gateway does not know, and whose title model the manifest does not
/// allow: the manifest's rule answers first, for every model it names.
#[tokio::test(flavor = "multi_thread")]
async fn a_presets_title_model_outside_the_manifest_is_denied_before_the_gateway_is_asked() {
    let rig = rig().await;
    let mut manifest = chat_manifest(false);
    manifest.id = "com.isonomic.titled".into();
    manifest.capabilities.models = Some(ModelAccess {
        ids: vec!["not-in-the-catalogue".into()],
        ..Default::default()
    });
    let app = rig.shell.scoped(rig.shell.grant(manifest).await.unwrap());
    let preset = "id = \"titled\"\nversion = 1\nname = \"Titled\"\nclass = \"interactive\"\n\n\
         [persona]\nprompt = \"Be brief.\"\n\n\
         [model]\nid = \"not-in-the-catalogue\"\nmax_output_tokens = 256\nreasoning = \"off\"\n\
         title_model = \"other\"\n\n\
         [limits]\ntokens = 20000\nsteps = 8\nwall_ms = 60000\n";
    let stored = app.agents().put_preset(preset).await.unwrap();
    let created = app.agents().create(&stored.id.to_string()).await;
    assert_eq!(code(created), ErrorCode::CapabilityDenied);
}
