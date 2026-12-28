// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The SDK's conformance checks against a test engine in a temporary
//! Capsule directory: the real broker, a real registry, token key and blob
//! store on disk, and the agents host over the engine's session log with a
//! scripted model (no check needs a model's words). The `models` calls go
//! to the engine's model gateway, with a stand-in worker and a model
//! server on a loopback port that serves the default embeddings model the
//! embeddings checks call. Never a user's Capsule.
//!
//! The hermetic run puts the apps' database behind a stand-in that runs no
//! SQL; the schema rules the `sql.schemas` check probes are decided above
//! it. The opt-in run starts a real database server the way the engine
//! does and runs every check against it:
//!
//!     ISONOMIC_TEST_POSTGRES_BIN=<bin dir> cargo test -p agents --test conformance -- --ignored
//!
//! (The server refuses to run as root.) Every check of what the engine
//! serves must pass.

mod conformance_models;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use agents::{deps::EngineLocale, EngineScopes, Parts, SqliteSessionStore};
use appdb::{Database, PgDatabase, StandIn};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock, Tier};
use harness_host::ScriptedModel;
use registry::GrantStore;
use supervisor::{postgres, ChildEnv, Stack};

async fn conform(paths: &CapsulePaths, stack: Arc<Stack>, db: Arc<dyn Database>) {
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::load_or_create(&paths.token_key()).unwrap(),
    ));
    let parts = Parts {
        store: Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap()),
        scopes: Arc::new(EngineScopes::new(Arc::clone(&apps), Arc::new(SystemClock))),
        model: Arc::new(ScriptedModel::default()),
        locale: EngineLocale {
            zone: "UTC".into(),
            offset_minutes: 0,
            language: "en".into(),
        },
        profile: Profile::Standard,
        engine_tools: false,
        commands: None,
        gateway: None,
        connections: None,
    };
    // The Capsule's own ID, as the engine reads it at its start: a backup's
    // snapshots are kept under it.
    paths.create_dirs().unwrap();
    let capsule_id = capsule_core::format::open(paths, "0.9.0")
        .unwrap()
        .capsule_id;
    // The engine's own permissions, in this Capsule: the grants the host
    // checks are the ones the `permissions` calls issue and end.
    let identity = identity::IdentityService::new(identity::Person::new(
        paths.root(),
        &capsule_id,
        identity::memory_backend(),
        Arc::new(SystemClock),
    ))
    .with_apps(Arc::clone(&apps))
    // A home folder of the test's own: without one nothing can be linked.
    .with_home(&paths.root().join("home"));
    let grants = Arc::new(agents::EngineGrants(identity.permissions()));
    let host = agents::start_with_grants(parts, Some(grants))
        .await
        .unwrap();
    let gateway = conformance_models::gateway(paths.root()).await;
    // No sign-in service: an ordinary build's account calls.
    let accounts =
        account::Accounts::open(paths.root(), None, identity.clone(), Arc::new(SystemClock));
    let account = Arc::new(account::Wire::new(Arc::clone(&accounts), None, || true));
    // The account's wallet: nobody is signed in, so nothing is asked or sent.
    let read = wallet::Wallet::new(
        Arc::new(wallet::NoPresence),
        Arc::new(wallet::SignedInAccount(accounts)),
        None,
        Arc::new(|| true),
    );
    let wallet = wallet::Wire::new(read, Arc::new(wallet::NotLive), Arc::new(SystemClock));
    // The engine's backup, with nothing to pause and no kit.
    let backup = Arc::new(backup::BackupService::new(backup::Options {
        paths: paths.clone(),
        capsule_id,
        engine: "0.9.0".into(),
        vault: Arc::new(vault::MemoryVault::default()),
        seal: Arc::new(backup::NoSeal),
        pause: Arc::new(backup::NoPause),
        clock: Arc::new(SystemClock),
        cloud: None,
        remote: Arc::new(|| true),
    }));
    let services = Services {
        backup,
        wallet: Arc::new(wallet),
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(db),
        agents: Arc::new(host),
        models: Arc::clone(&gateway) as Arc<dyn broker::Models>,
        identity: Arc::new(identity),
        // The engine's own connections, in this Capsule's folder, with
        // secrets in memory. The checks add a server at a closed port only.
        connections: Arc::new(connections::wire::Wire(
            connections::Connections::open(
                paths.root(),
                Arc::new(vault::MemoryVault::default()),
                connections::Options::default(),
            )
            .unwrap(),
        )),
        account,
    };
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    let server = tokio::spawn(broker::serve(bound, system.clone(), Arc::new(services)));

    // Not served yet; each comes with the change that serves it.
    // `account.local` asks for the account's computers too.
    const NOT_SERVED: [&str; 8] = [
        "account.local",
        "agent.",
        "documents.",
        "files.scoped",
        "memory.",
        "settings.",
        "shared.",
        "skills.",
    ];
    let served = |name: &str| !NOT_SERVED.iter().any(|not| name.starts_with(not));
    let window = isonomic_client::unix_connector(paths.window_socket());
    let engine = isonomic_client::unix_connector(paths.engine_socket());
    let mut report = isonomic_conformance::run_endpoints(window, engine).await;
    report.results.retain(|(name, _)| served(name));
    println!("{report}");
    server.abort();
    gateway.shutdown().await;
    report.assert_passed();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_engine_conforms() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let stack = Arc::new(Stack::new(None));
    conform(&paths, stack, Arc::new(StandIn::default())).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ISONOMIC_TEST_POSTGRES_BIN and a non-root user"]
async fn the_engine_conforms_on_a_real_database() {
    let bin = PathBuf::from(std::env::var_os("ISONOMIC_TEST_POSTGRES_BIN").expect("bin dir"));
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    paths.create_dirs().unwrap();
    let (stack, socket_dir) = start_database(&bin, &paths).await;
    let db = PgDatabase::new(
        socket_dir,
        postgres::SOCKET_PORT,
        postgres::SUPERUSER,
        postgres::DATABASE,
    );
    conform(&paths, Arc::clone(&stack), Arc::new(db)).await;
    stack.shutdown().await;
}

async fn start_database(bin: &Path, paths: &CapsulePaths) -> (Arc<Stack>, PathBuf) {
    let layout = postgres::PostgresLayout {
        postgres: bin.join("postgres"),
        initdb: bin.join("initdb"),
        data_dir: paths.service_dir(postgres::NAME),
        socket_dir: paths.service_socket_dir(postgres::NAME),
    };
    let prepared = postgres::prepare(&layout, Profile::Low, ChildEnv::minimal())
        .await
        .unwrap();
    let mut stack = Stack::new(None);
    stack.add(postgres::NAME, Tier::T1, prepared.config);
    let stack = Arc::new(stack);
    stack.start_tier_0_1().await.unwrap();
    (stack, layout.socket_dir)
}
