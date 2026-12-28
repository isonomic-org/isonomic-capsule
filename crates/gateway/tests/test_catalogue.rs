// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A test model catalogue over a real socket: its models are downloaded
//! from a loopback HTTP server in the test, the checksum still decides,
//! and its lower memory floor gives an 8 GiB machine a model. Nothing
//! leaves the machine.

use std::sync::Arc;
use std::time::Duration;

use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, RamDenial, RamGate};
use gateway::test_catalogue::TestCatalogue;
use gateway::{Gateway, Machine};
use isonomic_client::{unix_connector, Client, ClientError, DownloadStream, Options};
use isonomic_proto::models::{DownloadOutcome, DownloadProgress, ModelState};
use isonomic_proto::ErrorCode;
use registry::GrantStore;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const BODY: usize = 32 * 1024;
const GIB: u64 = 1 << 30;

struct Open;
impl RamGate for Open {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

/// Serves `body` for any GET.
async fn file_server(body: Vec<u8>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    port
}

fn catalogue(port: u16, hash: &str) -> String {
    let entry = |id: &str, file: &str, hash: &str| {
        format!(
            r#"{{"id":"{id}","name":"{id}","file_name":"{file}","source_url":"http://127.0.0.1:{port}/{file}","sha256":"{hash}","size_bytes":{BODY},"context_length":4096,"capabilities":["chat"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}}}"#
        )
    };
    format!(
        r#"{{"default_chat":"tiny","models":[{},{}]}}"#,
        entry("tiny", "tiny.gguf", hash),
        entry("wrong", "wrong.gguf", &"f".repeat(64)),
    )
}

struct Rig {
    _dir: tempfile::TempDir,
    shell: Client,
}

/// The gateway on a machine of `total` bytes, with the test catalogue and
/// the floor `floor` (the real one when `None`).
async fn rig(total: u64, floor: Option<u64>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let body: Vec<u8> = (0..BODY).map(|i| (i % 253) as u8).collect();
    let hash: String = Sha256::digest(&body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let port = file_server(body).await;
    let read = TestCatalogue::parse(&catalogue(port, &hash)).unwrap();
    let source = read.source();
    let models = dir.path().join("models");
    let mut gateway = Gateway::new(read.manifest, models, None, Arc::new(Open), false)
        .with_disk(Arc::new(gateway::FixedDisk(1 << 40)))
        .with_source(source)
        .with_machine(Machine {
            profile: "standard".into(),
            total_memory_bytes: total,
        });
    if let Some(floor) = floor {
        gateway = gateway.with_memory_floor(floor);
    }
    let services = Services {
        apps: Arc::new(Apps::new(
            GrantStore::in_memory().unwrap(),
            TokenKey::fixed([3; 32]),
        )),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(gateway),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    };
    let system = StackSystem::new(
        Arc::new(supervisor::Stack::new(None)),
        None,
        Arc::new(FixedHardware::with_total(total)),
        Profile::Standard,
    );
    tokio::spawn(broker::serve(
        broker::bind(&paths.engine_socket()).unwrap(),
        system,
        Arc::new(services),
    ));
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    Rig { _dir: dir, shell }
}

async fn last(stream: &mut DownloadStream) -> DownloadProgress {
    let mut seen = None;
    loop {
        // A limit that only ends a test that has already failed.
        let item = tokio::time::timeout(Duration::from_secs(30), stream.next()).await;
        match item.expect("no progress within 30 s") {
            Some(p) => seen = Some(p.unwrap()),
            None => return seen.expect("at least one event"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_from_this_computer_downloads_and_its_checksum_still_decides() {
    let rig = rig(16 * GIB, None).await;
    let models = rig.shell.models();
    let done = last(&mut models.download("tiny").await.unwrap()).await;
    assert_eq!(
        done.outcome,
        Some(DownloadOutcome::Installed),
        "{:?}",
        done.error
    );
    assert_eq!(done.received_bytes, BODY as u64);
    assert_eq!(
        models.info("tiny").await.unwrap().state,
        ModelState::Stopped
    );

    let refused = last(&mut models.download("wrong").await.unwrap()).await;
    assert_eq!(refused.outcome, Some(DownloadOutcome::Failed));
    assert!(refused.error.unwrap().message.contains("checksum"));
    assert_eq!(
        models.info("wrong").await.unwrap().state,
        ModelState::NotInstalled
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lower_floor_gives_a_small_machine_a_model_and_only_when_set() {
    let lowered = rig(8 * GIB, Some(GIB)).await;
    let models = lowered.shell.models();
    let first = models.recommended(None).await.unwrap();
    assert_eq!(
        (first.model.as_str(), first.profile.as_str()),
        ("tiny", "standard")
    );
    let entries = models.catalogue().await.unwrap();
    let tiny = entries.iter().find(|e| e.detail.info.id == "tiny").unwrap();
    assert!(tiny.fits, "{:?}", tiny.fit_reason);

    let real = rig(8 * GIB, None).await;
    match real.shell.models().recommended(None).await {
        Err(ClientError::Engine(e)) => {
            assert_eq!(e.code, ErrorCode::InsufficientMemory);
            assert_eq!(e.memory.unwrap().required_bytes, gateway::MEMORY_FLOOR);
        }
        other => panic!("{:?}", other.map(|r| r.model)),
    }
}
