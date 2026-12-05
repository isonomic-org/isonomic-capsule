// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A project's conversations end to end, over the engine's socket with the
//! SDK's client: Chat creates a conversation with the project's preset,
//! the model (scripted) sees the instructions, files and memory, saves a
//! note with `memory_write`, and the next conversation starts with it.
//! After a restart the project's preset is registered again. Hermetic: a
//! scripted model, a temporary Capsule, no network.

use std::sync::Arc;
use std::time::Duration;

use agents::{deps::EngineLocale, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, ManualClock, Profile, SystemClock};
use harness_core::AppId;
use harness_host::ScriptedModel;
use isonomic_client::{unix_connector, AppClient, Client, Options, SessionUpdate};
use isonomic_proto::agents::ListSessions;
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::{Capabilities, Manifest};
use projects::{wire, Author, ProjectStore, Projects};
use registry::GrantStore;
use serde_json::json;

fn chat_app() -> AppId {
    AppId::from("com.isonomic.chat")
}

struct Engine {
    chat: AppClient,
    model: Arc<ScriptedModel>,
    projects: Arc<Projects>,
}

/// The engine as the binary assembles it, on the Capsule at `root`.
async fn engine(root: &std::path::Path) -> Engine {
    let paths = CapsulePaths::new(root);
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([7; 32]),
    ));
    let model = Arc::new(ScriptedModel::default());
    let sessions = Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap());
    let projects = Arc::new(Projects::new(
        ProjectStore::open(&paths.registry_db()).unwrap(),
        Arc::new(ManualClock::at(1_700_000_000)),
    ));
    let host = agents::start(Parts {
        store: Arc::clone(&sessions),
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
        tools: projects::tools::project_tools(Arc::clone(&projects), sessions),
    })
    .await
    .unwrap();
    let failed = projects
        .attach(Arc::new(host.host().clone()))
        .await
        .unwrap();
    assert!(failed.is_empty(), "{failed:?}");
    let services = Services {
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(host),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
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
        unix_connector(paths.engine_socket()),
        Options::new("test"),
    );
    let manifest = Manifest {
        id: "com.isonomic.chat".into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess {}),
            ..Default::default()
        },
        schemas: vec![],
    };
    let chat = shell.scoped(shell.grant(manifest).await.unwrap());
    Engine {
        chat,
        model,
        projects,
    }
}

fn is_turn_end(update: &SessionUpdate) -> bool {
    match update {
        SessionUpdate::Event(e) => serde_json::to_value(&**e).unwrap()["type"]
            .as_str()
            .is_some_and(|t| t.starts_with("turn.end")),
        _ => false,
    }
}

/// Send `text` and wait for the turn to end.
async fn turn(chat: &AppClient, preset: &str, text: &str) -> harness_core::SessionId {
    let session = chat.agents().create(preset).await.unwrap();
    let mut stream = chat.agents().subscribe(&session, 0).await.unwrap();
    chat.agents().send_text(&session, text).await.unwrap();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), stream.next()).await;
        if is_turn_end(
            &next
                .expect("no turn end within 10 s")
                .expect("stream ended"),
        ) {
            return session;
        }
    }
}

/// The model's requests for turns, not titles.
fn turns(model: &ScriptedModel) -> Vec<harness_log::ModelRequest> {
    let requests = model.requests.lock().unwrap();
    requests
        .iter()
        .filter(|r| !agents::is_title(r))
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_conversation_reads_and_updates_its_memory() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path()).await;
    let caller = wire::WireCaller::App(chat_app());
    let created = wire::handle(
        &e.projects,
        &caller,
        "projects.create",
        json!({"name": "Kitchen", "instructions": "Answer in metric units."}),
    )
    .await
    .unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(id, "project-1");
    let put = json!({"project": id, "name": "budget.txt", "text": "Budget: 12000"});
    wire::handle(&e.projects, &caller, "projects.file_put", put)
        .await
        .unwrap();

    // The model saves a note, then answers.
    let write = json!({"key": "floor", "text": "The person chose an oak floor."});
    e.model.calls(&[("memory_write", &write.to_string())]);
    e.model.text("Noted.");
    let first = turn(&e.chat, &id, "We picked oak for the floor.").await;

    let sent = turns(&e.model);
    assert!(
        sent[0].system.contains("Answer in metric units."),
        "{}",
        sent[0].system
    );
    assert!(sent[0].system.contains("Budget: 12000"));
    let offered: Vec<_> = sent[0].tools.iter().map(|t| t.name.as_str()).collect();
    for name in projects::tools::TOOL_NAMES {
        assert!(offered.contains(name), "{offered:?}");
    }
    let memory = e.projects.store().memory(&chat_app(), &id).unwrap();
    assert_eq!(memory.len(), 1);
    assert_eq!(
        (memory[0].key.as_str(), memory[0].by),
        ("floor", Author::Model)
    );

    // The next conversation in the project starts with the note.
    let second = turn(&e.chat, &id, "What floor did we pick?").await;
    let sent = turns(&e.model);
    let last = sent.last().unwrap();
    assert!(
        last.system
            .contains("- floor: The person chose an oak floor."),
        "{}",
        last.system
    );

    // The project's conversations are listed with the wire as it is.
    let filter = ListSessions {
        preset: Some(id.as_str().into()),
        ..ListSessions::default()
    };
    let (listed, _) = e.chat.agents().list(filter).await.unwrap();
    let mut ids: Vec<_> = listed.iter().map(|s| s.id.clone()).collect();
    ids.sort();
    let mut want = vec![first, second];
    want.sort();
    assert_eq!(ids, want);

    // A plain chat is not offered the project tools.
    turn(&e.chat, "chat", "Hello.").await;
    let sent = turns(&e.model);
    let plain = sent.last().unwrap();
    assert!(!plain.system.contains("Kitchen"), "{}", plain.system);
    assert!(!plain.tools.iter().any(|t| t.name.starts_with("memory_")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_engine_registers_its_projects_again() {
    let dir = tempfile::tempdir().unwrap();
    {
        let store = ProjectStore::open(&CapsulePaths::new(dir.path()).registry_db()).unwrap();
        let p = store
            .create(&chat_app(), "Garden", "Plants only.", 1)
            .unwrap();
        store
            .put_note(&chat_app(), &p.id, "soil", "Clay soil", Author::Person, 2)
            .unwrap();
    }
    let e = engine(dir.path()).await;
    turn(&e.chat, "project-1", "What should I plant?").await;
    let sent = turns(&e.model);
    assert!(
        sent[0].system.contains("Plants only."),
        "{}",
        sent[0].system
    );
    assert!(sent[0].system.contains("- soil: Clay soil"));
}
