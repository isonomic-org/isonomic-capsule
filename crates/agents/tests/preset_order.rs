// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An app storing a new version of its preset while it creates a session
//! from it: the session runs on a version whose models were all checked
//! against the app's manifest, never on one stored in between. A smoke
//! test of that rule: the window it guards is too narrow to hit reliably,
//! so the turns themselves are tested in `agents::preset_order`.

use std::sync::Arc;

use agents::{deps::EngineLocale, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use harness_host::ScriptedModel;
use isonomic_client::{unix_connector, AppClient, Client, ClientError, Options};
use isonomic_proto::manifest::{AgentsAccess, ModelAccess};
use isonomic_proto::{Capabilities, ErrorCode, Manifest};
use registry::GrantStore;

struct Engine {
    _dir: tempfile::TempDir,
    socket: std::path::PathBuf,
    shell: Client,
    _model: Arc<ScriptedModel>,
    _scopes: Arc<EngineScopes>,
}

fn manifest(name: &str) -> Manifest {
    Manifest {
        id: format!("com.isonomic.{name}"),
        name: name.into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess::default()),
            models: Some(ModelAccess {
                ids: vec!["allowed".into()],
                ..Default::default()
            }),
            ..Default::default()
        },
        schemas: vec![],
    }
}

async fn engine() -> Engine {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([5; 32]),
    ));
    let model = Arc::new(ScriptedModel::default());
    let scopes = Arc::new(EngineScopes::new(Arc::clone(&apps), Arc::new(SystemClock)));
    let parts = Parts {
        store: Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap()),
        scopes: Arc::clone(&scopes),
        model: model.clone(),
        locale: EngineLocale {
            zone: "Europe/Lisbon".into(),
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
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    Engine {
        socket: paths.engine_socket(),
        _dir: dir,
        shell,
        _model: model,
        _scopes: scopes,
    }
}

/// The app on two connections of its own, as two of its windows would be.
async fn app(engine: &Engine, name: &str) -> (AppClient, AppClient) {
    let token = engine.shell.grant(manifest(name)).await.unwrap();
    let connect = || {
        Client::start(
            &tokio::runtime::Handle::current(),
            unix_connector(engine.socket.clone()),
            Options::for_app("test"),
        )
    };
    (connect().scoped(token.clone()), connect().scoped(token))
}

/// The preset at `version`, its title written by `title`.
fn preset(version: u32, title: &str) -> String {
    format!(
        "id = \"racing\"\nversion = {version}\nname = \"Racing\"\nclass = \"interactive\"\n\n\
         [persona]\nprompt = \"Be brief.\"\n\n\
         [model]\nid = \"allowed\"\nmax_output_tokens = 256\nreasoning = \"off\"\n\
         title_model = \"{title}\"\n\n\
         [limits]\ntokens = 20000\nsteps = 8\nwall_ms = 60000\n"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_never_runs_on_a_preset_version_stored_while_it_was_checked() {
    let engine = engine().await;
    let (one, two) = app(&engine, "racing").await;
    let (agents, other) = (one.agents(), two.agents());
    let mut version = 1;
    for _ in 0..20 {
        // An odd version names only allowed models; the even one after it
        // names a title model the manifest does not allow.
        let stored = agents
            .put_preset(&preset(version, "allowed"))
            .await
            .unwrap();
        let id = stored.id.to_string();
        let next = preset(version + 1, "denied");
        let (created, put) = tokio::join!(agents.create(&id), other.put_preset(&next));
        put.unwrap();
        match created {
            Ok(session) => {
                let open = agents.open(&session).await.unwrap();
                let used = open.summary.preset.version;
                assert_eq!(used % 2, 1, "a session ran on unchecked version {used}");
            }
            Err(ClientError::Engine(e)) => assert_eq!(e.code, ErrorCode::CapabilityDenied),
            Err(other) => panic!("{other:?}"),
        }
        version += 2;
    }
}
