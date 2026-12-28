// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Client tools through the socket: an app registers a tool on its
//! session, the model (scripted) calls it, and the call reaches the app as
//! a `tool.call` event while it is connected. The app's `tools.result`
//! closes the call `ok`. An app that drops its connection mid-call leaves
//! the call waiting for it, and answers it once it is back.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use agents::{deps::EngineLocale, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use harness_host::ScriptedModel;
use isonomic_client::{unix_connector, Client, Options, SessionStream, SessionUpdate};
use isonomic_proto::agents::schema::{Concurrency, Event, ToolKind, ToolOutcome, Value};
use isonomic_proto::agents::{ClientToolResult, ToolSpec};
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::{Capabilities, Manifest, Token};
use registry::GrantStore;

const APP: &str = "com.isonomic.rooms";

fn manifest() -> Manifest {
    Manifest {
        id: APP.into(),
        name: "Rooms".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess::default()),
            ..Default::default()
        },
        schemas: vec![],
    }
}

fn book() -> ToolSpec {
    ToolSpec {
        name: "book_room".into(),
        description: "Book a room.".into(),
        input_schema: Value::object([("type", Value::from("object"))]),
        kind: ToolKind::Client,
        effects: vec![],
        concurrency: Concurrency::Serial,
        scope: None,
    }
}

/// Serve an engine on a scripted model at `root`; return the shell.
async fn engine(root: &Path) -> (Client, Arc<ScriptedModel>) {
    let paths = CapsulePaths::new(root);
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([7; 32]),
    ));
    let model = Arc::new(ScriptedModel::default());
    let parts = Parts {
        store: Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap()),
        scopes: Arc::new(EngineScopes::new(Arc::clone(&apps), Arc::new(SystemClock))),
        model: model.clone(),
        locale: EngineLocale {
            zone: "UTC".into(),
            offset_minutes: 0,
            language: "en".into(),
        },
        profile: Profile::Standard,
        engine_tools: false,
        gateway: None,
        connections: None,
        commands: None,
    };
    let host = agents::start(parts).await.unwrap();
    let services = Services {
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(host),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    };
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    tokio::spawn(broker::serve(bound, system, Arc::new(services)));
    (connect(root), model)
}

/// A connection of its own, as a separate app process would have.
fn connect(root: &Path) -> Client {
    Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(CapsulePaths::new(root).window_socket()),
        Options::new("test"),
    )
}

/// Read updates until an event `wanted` says yes to; return the events.
/// The limit only catches a hang; nothing waits on it.
async fn until(stream: &mut SessionStream, wanted: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(30), stream.next()).await;
        let update = next
            .unwrap_or_else(|_| panic!("stuck after {seen:?}"))
            .expect("stream ended");
        if let SessionUpdate::Event(e) = update {
            let done = wanted(&e.event);
            seen.push(e.event.clone());
            if done {
                return seen;
            }
        }
    }
}

fn is_call(e: &Event) -> bool {
    matches!(e, Event::ToolCall(c) if c.kind == ToolKind::Client)
}

fn closed_ok(events: &[Event]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::ToolResult(r) if r.outcome == ToolOutcome::Ok))
}

fn call_id(events: &[Event]) -> isonomic_proto::agents::CallId {
    match events.last() {
        Some(Event::ToolCall(call)) => call.call.clone(),
        other => panic!("not a tool call: {other:?}"),
    }
}

fn result(session: &isonomic_proto::agents::SessionId, events: &[Event]) -> ClientToolResult {
    ClientToolResult {
        user_action: None,
        session: session.clone(),
        call: call_id(events),
        content: vec![],
        error: None,
    }
}

async fn grant(shell: &Client) -> Token {
    shell.grant(manifest()).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_tool_call_reaches_the_connected_app_and_its_result_closes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (shell, model) = engine(dir.path()).await;
    let token = grant(&shell).await;
    let own = connect(dir.path());
    let app = own.scoped(token).agents();

    let session = app.create("test").await.unwrap();
    app.register_client_tools(&session, vec![book()])
        .await
        .unwrap();
    let mut stream = app.subscribe(&session, 0).await.unwrap();
    model.calls(&[("book_room", r#"{"note":"Book the room"}"#)]);
    model.text("Booked.");
    app.send_text(&session, "Book the room.").await.unwrap();

    let events = until(&mut stream, is_call).await;
    app.tool_result(result(&session, &events)).await.unwrap();
    let mut events = events;
    events.extend(until(&mut stream, |e| matches!(e, Event::TurnEnd(_))).await);
    assert!(closed_ok(&events), "{events:?}");
    assert!(!awaits_client(&events), "the app is connected: {events:?}");
}

/// Any `session.status` that waits on the app.
fn awaits_client(events: &[Event]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::SessionStatus(s) if !s.calls.is_empty()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_waits_for_an_app_that_dropped_and_closes_once_it_is_back() {
    let dir = tempfile::tempdir().unwrap();
    let (shell, model) = engine(dir.path()).await;
    let token = grant(&shell).await;

    let first = connect(dir.path());
    let app = first.scoped(token.clone()).agents();
    let session = app.create("test").await.unwrap();
    app.register_client_tools(&session, vec![book()])
        .await
        .unwrap();
    let mut stream = app.subscribe(&session, 0).await.unwrap();
    model.calls(&[("book_room", "{}")]);
    model.text("Booked.");
    app.send_text(&session, "Book the room.").await.unwrap();
    let seen = until(&mut stream, is_call).await;
    let call = result(&session, &seen);

    // The app goes away with the call open: every handle of its connection.
    drop((stream, app, first));

    // The shell's view: the session waits for the app, not timed out.
    let mut watch = shell.agents().subscribe(&session, 0).await.unwrap();
    let waiting = until(&mut watch, |e| awaits_client(std::slice::from_ref(e))).await;
    assert!(!closed_ok(&waiting), "{waiting:?}");

    // Back on a new connection, the app answers the call it was given.
    let second = connect(dir.path());
    let app = second.scoped(token).agents();
    app.tool_result(call).await.unwrap();
    let events = until(&mut watch, |e| matches!(e, Event::TurnEnd(_))).await;
    assert!(closed_ok(&events), "{events:?}");
}
