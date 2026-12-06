// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `models.stream` over a real socket: a reply the model server did not
//! finish ends with `stop: error`, never `end`. Against a scripted model
//! server and a stand-in worker program.

use std::sync::Arc;
use std::time::Duration;

use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, RamDenial, RamGate};
use gateway::Gateway;
use isonomic_client::{unix_connector, Client, Options};
use isonomic_inference_testkit::write_script;
use isonomic_model_library::Manifest;
use isonomic_proto::models::{Message, StopReason, StreamRequest};
use isonomic_proto::ErrorCode;
use registry::GrantStore;
use test_support::model_server::{ScriptedModelServer, HELLO, WORLD_AND_FINISH};

struct Open;

impl RamGate for Open {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

/// The shell's client of an engine whose one chat model runs on `port`.
async fn shell(root: &std::path::Path, port: u16) -> Client {
    let paths = CapsulePaths::new(root);
    let models = root.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("small.gguf"), [0u8; 16]).unwrap();
    let hash = "0".repeat(64);
    let manifest = Manifest::from_json(&format!(
        r#"{{"default_chat":"chat-small","models":[{{"id":"chat-small","name":"Chat small","file_name":"small.gguf","source_url":"https://example.invalid/small.gguf","sha256":"{hash}","size_bytes":16,"context_length":4096,"capabilities":["chat"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}}}]}}"#
    ))
    .unwrap();
    let program = write_script(root, "stand-in", "#!/bin/sh\nexec /bin/sleep 3600\n");
    let gateway = Gateway::new(manifest, models, Some(program), Arc::new(Open), false)
        .with_configure(Box::new(move |config| {
            config.port = Some(port);
            config.idle_unload = None;
            config.probe_interval = Duration::from_millis(20);
        }));
    let services = Services {
        apps: Arc::new(Apps::new(
            GrantStore::in_memory().unwrap(),
            TokenKey::fixed([4; 32]),
        )),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(gateway),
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
    Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.engine_socket()),
        Options::new("test"),
    )
}

fn hello() -> StreamRequest {
    StreamRequest {
        messages: vec![Message::user("hi")],
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_with_no_finish_reason_ends_in_an_error_not_an_end() {
    let dir = tempfile::tempdir().unwrap();
    // The server writes the start of a reply and closes the connection.
    let server = ScriptedModelServer::start(&[HELLO]);
    let shell = shell(dir.path(), server.port()).await;

    let mut stream = shell.models().stream(hello()).await.unwrap();
    let (mut text, mut stops, mut failure) = (String::new(), Vec::new(), None);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.text);
        stops.extend(chunk.stop);
        failure = failure.or(chunk.error);
    }
    assert_eq!(text, "Hello");
    assert_eq!(
        stops,
        [StopReason::Error],
        "a cut-off reply ended as complete"
    );
    let failure = failure.expect("the last chunk says why");
    assert_eq!(failure.code, ErrorCode::ModelUnavailable);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_reply_still_ends_with_end() {
    let dir = tempfile::tempdir().unwrap();
    let whole = format!("{HELLO}{WORLD_AND_FINISH}");
    let server = ScriptedModelServer::start(&[&whole]);
    let shell = shell(dir.path(), server.port()).await;

    let mut stream = shell.models().stream(hello()).await.unwrap();
    let (mut text, mut stops) = (String::new(), Vec::new());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.text);
        stops.extend(chunk.stop);
    }
    assert_eq!(text, "Hello world");
    assert_eq!(stops, [StopReason::End]);
}
