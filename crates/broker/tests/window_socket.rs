// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The window socket is served beside the engine socket: each answers the
//! same window.

use std::sync::Arc;

use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile};
use isonomic_client::{unix_connector, Client, Options};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_connects_on_either_socket() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    paths.create_dirs().unwrap();
    let services = Services {
        apps: Arc::new(Apps::new(
            registry::GrantStore::in_memory().unwrap(),
            TokenKey::fixed([7; 32]),
        )),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
    };
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    tokio::spawn(broker::serve(bound, system, Arc::new(services)));

    for socket in [paths.engine_socket(), paths.window_socket()] {
        let runtime = tokio::runtime::Handle::current();
        let window = Client::start(&runtime, unix_connector(socket), Options::new("window"));
        window.status().await.unwrap();
    }
}
