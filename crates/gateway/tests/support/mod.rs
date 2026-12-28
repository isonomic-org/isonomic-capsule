// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A gateway behind a real engine socket, with one chat model whose
//! worker is a stand-in program and whose model server is the test's.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, RamDenial, RamGate};
use gateway::Gateway;
use isonomic_client::{unix_connector, Client, Options};
use isonomic_inference_testkit::write_script;
use isonomic_model_library::Manifest;
use isonomic_proto::models::{Message, StreamRequest};
use registry::GrantStore;

struct Open;

impl RamGate for Open {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

/// The stand-in worker: writes its process id on a line of its own in
/// [`worker_pids`] each time it is started, then waits like a server.
const WORKER: &str = "#!/bin/sh\necho $$ >> \"$0.pids\"\nexec /bin/sleep 3600\n";

/// The process id of every worker started so far, in order.
pub fn worker_pids(root: &Path) -> Vec<i32> {
    let file: PathBuf = root.join("stand-in.pids");
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.lines().map(|l| l.trim().parse().unwrap()).collect()
}

/// The shell's client of an engine whose one chat model runs on `port`.
pub async fn shell(root: &Path, port: u16) -> Client {
    engine(root, port).await.0
}

/// The same, and the gateway itself, for what the engine binary does to
/// it directly (its shutdown).
pub async fn engine(root: &Path, port: u16) -> (Client, Arc<Gateway>) {
    let paths = CapsulePaths::new(root);
    let gateway = Arc::new(local_gateway(root, port));
    serve(&paths, gateway)
}

/// A gateway whose one chat model, `chat-small`, runs on `port`.
pub fn local_gateway(root: &Path, port: u16) -> Gateway {
    let models = root.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("small.gguf"), [0u8; 16]).unwrap();
    let hash = "0".repeat(64);
    let manifest = Manifest::from_json(&format!(
        r#"{{"default_chat":"chat-small","models":[{{"id":"chat-small","name":"Chat small","file_name":"small.gguf","source_url":"https://example.invalid/small.gguf","sha256":"{hash}","size_bytes":16,"context_length":4096,"capabilities":["chat"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}}}]}}"#
    ))
    .unwrap();
    let program = write_script(root, "stand-in", WORKER);
    Gateway::new(manifest, models, Some(program), Arc::new(Open), false).with_configure(Box::new(
        move |config| {
            config.port = Some(port);
            // The stand-in logs no listening line; the fake server answers for it.
            config.wait_for_listening_line = false;
            config.idle_unload = None;
            config.probe_interval = Duration::from_millis(20);
        },
    ))
}

/// `gateway` behind an engine socket in `paths`, and the shell's client.
pub fn serve(paths: &CapsulePaths, gateway: Arc<Gateway>) -> (Client, Arc<Gateway>) {
    let services = Services {
        apps: Arc::new(Apps::new(
            GrantStore::in_memory().unwrap(),
            TokenKey::fixed([4; 32]),
        )),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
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
    let client = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    (client, gateway)
}

pub fn hello() -> StreamRequest {
    StreamRequest {
        messages: vec![Message::user("hi")],
        ..Default::default()
    }
}
