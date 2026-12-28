// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Client tools for an app on a shared connection: the window runs the
//! app over its own connection (`client.scoped(token)`). The app counts
//! as connected while its session stream is live, not while the socket
//! is open, so an app whose stream ends mid-call is gone: the session
//! awaits it, and the call ends `client.gone` at its deadline. A stream
//! opened again brings it back, and an app's going is told to the host
//! only when a call handed to it is open, so switching streams writes
//! nothing into its other sessions. Hermetic: the host's clock is a manual
//! one, moved by the test, and the model is scripted.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use agents::deps::TokioSpawner;
use agents::{ConnectedApps, EngineAgents, EngineScopes, SqliteSessionStore};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use harness_host::{
    memory_config, Deps, FixedLocale, Host, InProcessExecutor, ManualClock, MemoryBlobs,
    ScriptedModel,
};
use isonomic_client::{unix_connector, Client, Options, SessionStream, SessionUpdate};
use isonomic_proto::agents::schema::{Concurrency, Event, Status, ToolKind, ToolOutcome, Value};
use isonomic_proto::agents::{ClientToolResult, ToolSpec};
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::{Capabilities, Manifest};
use registry::GrantStore;

/// When the host's clock starts.
const START: u64 = 1_800_000_000_000;

struct Engine {
    shell: Client,
    host: Host,
    clock: Arc<ManualClock>,
    model: Arc<ScriptedModel>,
    clients: Arc<ConnectedApps>,
}

/// Serve an engine whose host runs on a manual clock at `root`.
async fn engine(root: &Path) -> Engine {
    let paths = CapsulePaths::new(root);
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([8; 32]),
    ));
    let scopes = Arc::new(EngineScopes::new(Arc::clone(&apps), Arc::new(SystemClock)));
    let store = Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap());
    let model = Arc::new(ScriptedModel::default());
    let clock = Arc::new(ManualClock::new(START));
    let clients = Arc::new(ConnectedApps::default());
    let spawner = Arc::new(TokioSpawner);
    // The deprecated fields must still be named; all are left empty.
    #[allow(deprecated)]
    let deps = Deps {
        store: store.clone(),
        model: model.clone(),
        clients: clients.clone(),
        scopes: scopes.clone(),
        blobs: Arc::new(MemoryBlobs::default()),
        spawner: spawner.clone(),
        clock: clock.clone(),
        executor: Arc::new(InProcessExecutor::new(spawner)),
        locale: Arc::new(FixedLocale),
        kits: Vec::new(),
        results: Arc::new(harness_tools::MemoryResults::new()),
        presets: store.clone(),
        grants: None,
        files: None,
        skills: None,
        web: Default::default(),
        exec: None,
    };
    let host = Host::new(deps, memory_config());
    host.recover().await.unwrap();
    let agents = EngineAgents::new(host.clone(), store, None)
        .with_scopes(scopes)
        .with_clients(clients.clone());
    let services = Services {
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(agents),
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
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    Engine {
        shell,
        host,
        clock,
        model,
        clients,
    }
}

fn manifest() -> Manifest {
    Manifest {
        id: ROOMS.into(),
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

/// The deadline of a `session.status` that waits on the app.
fn awaiting(e: &Event) -> Option<u64> {
    match e {
        Event::SessionStatus(s) if s.status == Status::AwaitingClient => s.deadline,
        _ => None,
    }
}

fn is_active(e: &Event) -> bool {
    matches!(e, Event::SessionStatus(s) if s.status == Status::Active)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_whose_stream_ends_on_a_shared_connection_is_gone_at_the_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path()).await;
    let token = e.shell.grant(manifest()).await.unwrap();
    // The app runs over the shell's own connection, which stays open.
    let app = e.shell.scoped(token).agents();
    let session = app.create("test").await.unwrap();
    app.register_client_tools(&session, vec![book()])
        .await
        .unwrap();
    let mut stream = app.subscribe(&session, 0).await.unwrap();
    let mut watch = e.shell.agents().subscribe(&session, 0).await.unwrap();
    e.model.calls(&[("book_room", "{}")]);
    e.model.text("The room could not be booked.");
    app.send_text(&session, "Book the room.").await.unwrap();
    until(&mut stream, is_call).await;

    // The app goes away with the call open; the connection does not.
    drop(stream);
    let seen = until(&mut watch, |e| awaiting(e).is_some()).await;
    let deadline = seen.last().and_then(awaiting).unwrap();
    assert!(deadline > START, "{seen:?}");

    // At the deadline the call ends `client.gone`, and the turn goes on.
    e.clock.advance(deadline - START);
    e.host.tick();
    let events = until(&mut watch, |e| matches!(e, Event::TurnEnd(_))).await;
    let gone = events.iter().find_map(|e| match e {
        Event::ToolResult(r) => Some(r),
        _ => None,
    });
    let gone = gone.unwrap_or_else(|| panic!("no result: {events:?}"));
    assert_eq!(gone.outcome, ToolOutcome::Timeout, "{events:?}");
    assert_eq!(gone.error.as_ref().unwrap().code, "client.gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_opens_its_stream_again_is_back_and_answers_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path()).await;
    let token = e.shell.grant(manifest()).await.unwrap();
    let app = e.shell.scoped(token).agents();
    let session = app.create("test").await.unwrap();
    app.register_client_tools(&session, vec![book()])
        .await
        .unwrap();
    let mut stream = app.subscribe(&session, 0).await.unwrap();
    let mut watch = e.shell.agents().subscribe(&session, 0).await.unwrap();
    e.model.calls(&[("book_room", "{}")]);
    e.model.text("Booked.");
    app.send_text(&session, "Book the room.").await.unwrap();
    let seen = until(&mut stream, is_call).await;
    let call = match seen.last() {
        Some(Event::ToolCall(c)) => c.call.clone(),
        other => panic!("not a tool call: {other:?}"),
    };
    drop(stream);
    until(&mut watch, |e| awaiting(e).is_some()).await;

    // Back on a new stream: the session is active again, and the app's
    // result closes the call.
    let _stream = app.subscribe(&session, 0).await.unwrap();
    until(&mut watch, is_active).await;
    let result = ClientToolResult {
        user_action: None,
        session: session.clone(),
        call,
        content: vec![],
        error: None,
    };
    app.tool_result(result).await.unwrap();
    let events = until(&mut watch, |e| matches!(e, Event::TurnEnd(_))).await;
    let ok = |e: &Event| matches!(e, Event::ToolResult(r) if r.outcome == ToolOutcome::Ok);
    assert!(events.iter().any(ok), "{events:?}");
}

const ROOMS: &str = "com.isonomic.rooms";

/// Wait until the app has `n` live streams: a stream's end is counted
/// once the broker has stopped it. The bound only catches a hang.
async fn streams(e: &Engine, n: usize) {
    let app = harness_core::AppId::from(ROOMS);
    let what = format!("the app to have {n} streams");
    test_support::bound::until(&what, || e.clients.streams(&app) == n).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_streams_writes_nothing_into_the_apps_other_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path()).await;
    let token = e.shell.grant(manifest()).await.unwrap();
    let app = e.shell.scoped(token).agents();
    let (shown, other) = (
        app.create("test").await.unwrap(),
        app.create("test").await.unwrap(),
    );
    let before = app.open(&other).await.unwrap().summary;

    // The app's only stream ends and another opens, no call open.
    let stream = app.subscribe(&shown, 0).await.unwrap();
    drop(stream);
    streams(&e, 0).await;
    let _stream = app.subscribe(&shown, 0).await.unwrap();
    streams(&e, 1).await;

    let after = app.open(&other).await.unwrap().summary;
    assert_eq!(after.last_seq, before.last_seq, "an event was written");
    assert_eq!(after.updated_at, before.updated_at);
    let shown = app.open(&shown).await.unwrap().summary;
    assert_eq!(shown.status, Status::Active);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_with_another_stream_open_stays_connected_when_one_ends() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path()).await;
    let token = e.shell.grant(manifest()).await.unwrap();
    let app = e.shell.scoped(token).agents();
    let session = app.create("test").await.unwrap();
    app.register_client_tools(&session, vec![book()])
        .await
        .unwrap();
    let mut first = app.subscribe(&session, 0).await.unwrap();
    let _second = app.subscribe(&session, 0).await.unwrap();
    streams(&e, 2).await;
    let mut watch = e.shell.agents().subscribe(&session, 0).await.unwrap();
    e.model.calls(&[("book_room", "{}")]);
    e.model.text("Booked.");
    app.send_text(&session, "Book the room.").await.unwrap();
    let seen = until(&mut first, is_call).await;
    let call = match seen.last() {
        Some(Event::ToolCall(c)) => c.call.clone(),
        other => panic!("not a tool call: {other:?}"),
    };

    // One stream ends with the call open; the other keeps the app here.
    drop(first);
    streams(&e, 1).await;
    let result = ClientToolResult {
        user_action: None,
        session: session.clone(),
        call,
        content: vec![],
        error: None,
    };
    app.tool_result(result).await.unwrap();
    let events = until(&mut watch, |e| matches!(e, Event::TurnEnd(_))).await;
    let ok = |e: &Event| matches!(e, Event::ToolResult(r) if r.outcome == ToolOutcome::Ok);
    assert!(events.iter().any(ok), "{events:?}");
    assert!(!events.iter().any(|e| awaiting(e).is_some()), "{events:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_purge_ends_the_apps_stream_and_its_presence() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path()).await;
    let token = e.shell.grant(manifest()).await.unwrap();
    let app = e.shell.scoped(token).agents();
    let session = app.create("test").await.unwrap();
    let mut stream = app.subscribe(&session, 0).await.unwrap();
    streams(&e, 1).await;

    e.shell.agents().purge(Some(ROOMS)).await.unwrap();
    let ended = loop {
        let next = tokio::time::timeout(Duration::from_secs(30), stream.next()).await;
        match next.expect("the stream did not end") {
            Some(SessionUpdate::Ended(reason)) => break reason,
            Some(_) => continue,
            None => panic!("the stream closed with no end"),
        }
    };
    assert_eq!(ended, isonomic_proto::agents::EndReason::Purged);
    streams(&e, 0).await;
}
