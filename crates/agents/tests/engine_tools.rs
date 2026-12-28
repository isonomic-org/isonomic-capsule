// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's own tools in a chat turn: with them served, a session on
//! the chat preset offers the model what the preset allows (ask the
//! person, a to-do list, a plan, the time). Through the socket, on a
//! scripted model.

use std::sync::Arc;
use std::time::Duration;

use agents::{deps::EngineLocale, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use harness_host::ScriptedModel;
use isonomic_client::{unix_connector, Client, Options, SessionUpdate};
use isonomic_proto::agents::schema::Event;
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::{Capabilities, Manifest};
use registry::GrantStore;

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_session_offers_the_presets_engine_tools() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([8; 32]),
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
        engine_tools: true,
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
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    let manifest = Manifest {
        id: "com.isonomic.chat".into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess::default()),
            ..Default::default()
        },
        schemas: vec![],
    };
    let chat = shell.scoped(shell.grant(manifest).await.unwrap()).agents();

    model.text("Hello.");
    let session = chat.create("chat").await.unwrap();
    let mut stream = chat.subscribe(&session, 0).await.unwrap();
    chat.send_text(&session, "Hi").await.unwrap();
    loop {
        // The limit only catches a hang; nothing waits on it.
        let next = tokio::time::timeout(Duration::from_secs(30), stream.next()).await;
        let update = next.expect("stuck").expect("stream ended");
        if let SessionUpdate::Event(e) = update {
            if matches!(e.event, Event::TurnEnd(_)) {
                break;
            }
        }
    }

    let requests = model.requests.lock().unwrap().clone();
    let offered: Vec<_> = requests[0].tools.iter().map(|t| t.name.as_str()).collect();
    for tool in ["ask_user", "todo", "plan", "now"] {
        assert!(offered.contains(&tool), "{tool} not offered: {offered:?}");
    }
}
