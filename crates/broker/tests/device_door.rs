// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The door for streams from the person's other devices, over in-memory
//! streams: the wire's hello and framing as on the engine socket, never
//! the shell, never an app's token, every call refused for now, and a
//! connection limit of its own with no place kept for the shell.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use broker::{Apps, Blobs, DeviceDoor, Events, Limits, Services, Sql, System, TokenKey};
use capsule_core::CapsulePaths;
use devices::Fingerprint;
use isonomic_proto::io::{read_message, write_message};
use isonomic_proto::{
    Call, ClientMessage, ErrorCode, HardwareProfile, Manifest, Outcome, ServerMessage,
    ServiceState, ServiceStatus, SystemStatus, Token,
};
use registry::GrantStore;
use test_support::bound::within;
use tokio::io::DuplexStream;
use tokio::sync::broadcast;

/// A system that only notes whether it was asked to shut down.
#[derive(Default)]
struct Quiet {
    shutdown: AtomicBool,
}

impl System for Quiet {
    fn status(&self) -> SystemStatus {
        SystemStatus {
            aggregate: ServiceState::Healthy,
            services: Vec::new(),
            cold_start_ms: None,
        }
    }
    fn changes(&self) -> broadcast::Receiver<ServiceStatus> {
        broadcast::channel(1).1
    }
    fn logs(&self, _: &str, _: usize) -> Option<Vec<String>> {
        None
    }
    fn profile(&self) -> HardwareProfile {
        HardwareProfile {
            profile: "standard".into(),
            total_memory_bytes: 16 << 30,
            available_memory_bytes: 8 << 30,
        }
    }
    fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }
}

struct Engine {
    door: DeviceDoor,
    system: Arc<Quiet>,
    apps: Arc<Apps>,
    _dir: tempfile::TempDir,
}

fn engine(limits: Limits) -> Engine {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    std::fs::create_dir_all(paths.blobs_dir()).unwrap();
    let apps = Arc::new(Apps::new(
        GrantStore::in_memory().unwrap(),
        TokenKey::fixed([7; 32]),
    ));
    let services = Arc::new(Services {
        apps: Arc::clone(&apps),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    });
    let system = Arc::new(Quiet::default());
    let door = DeviceDoor::new(system.clone(), services, limits);
    Engine {
        door,
        system,
        apps,
        _dir: dir,
    }
}

fn device() -> Fingerprint {
    Fingerprint::parse(&"ab".repeat(32)).unwrap()
}

async fn next(stream: &mut DuplexStream) -> Option<ServerMessage> {
    within("a message", read_message::<_, ServerMessage>(stream))
        .await
        .unwrap()
}

async fn hello(stream: &mut DuplexStream) {
    let hello = ClientMessage::Hello {
        versions: vec![0],
        client: "test".into(),
    };
    write_message(stream, &hello).await.unwrap();
    assert!(matches!(
        next(stream).await,
        Some(ServerMessage::Welcome { .. })
    ));
}

async fn call(stream: &mut DuplexStream, id: u64, token: Option<Token>, call: Call) -> Outcome {
    let request = ClientMessage::Request { id, token, call };
    write_message(stream, &request).await.unwrap();
    match next(stream).await {
        Some(ServerMessage::Response { id: got, outcome }) if got == id => outcome,
        other => panic!("expected response {id}, got {other:?}"),
    }
}

fn denied(outcome: &Outcome) -> &str {
    match outcome {
        Outcome::Error(e) if e.code == ErrorCode::CapabilityDenied => &e.message,
        other => panic!("expected capability_denied, got {other:?}"),
    }
}

fn manifest() -> Manifest {
    Manifest {
        id: "com.isonomic.hello".into(),
        name: "Hello".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Default::default(),
        schemas: vec![],
    }
}

#[tokio::test]
async fn a_device_says_hello_as_on_the_engine_socket_and_is_never_the_shell() {
    let engine = engine(DeviceDoor::default_limits());
    let (mut ours, theirs) = tokio::io::duplex(1 << 16);
    let served = engine.door.serve(theirs, device());

    // Before hello: the same answer the engine socket gives.
    let early = call(&mut ours, 1, None, Call::SystemStatus).await;
    assert!(matches!(early, Outcome::Error(e) if e.code == ErrorCode::HelloRequired));
    hello(&mut ours).await;

    // No token is not the shell here: every call is refused, and the
    // connection goes on.
    let calls = [
        Call::SystemStatus,
        Call::SystemShutdown,
        Call::SystemSubscribe,
        Call::ModelsList,
        Call::AppsGrant {
            manifest: Box::new(manifest()),
        },
    ];
    for (n, c) in calls.into_iter().enumerate() {
        let method = c.method();
        let outcome = call(&mut ours, 10 + n as u64, None, c).await;
        assert!(denied(&outcome).contains(method), "{method}");
    }
    assert!(!engine.system.shutdown.load(Ordering::SeqCst));
    assert!(
        engine.apps.manifests().unwrap().is_empty(),
        "nothing was granted"
    );

    drop(ours);
    within("the connection to end", served).await.unwrap();
}

#[tokio::test]
async fn a_request_from_a_device_carrying_an_app_token_is_refused_even_a_valid_one() {
    let engine = engine(DeviceDoor::default_limits());
    let token = engine.apps.grant(&manifest()).unwrap();
    let (mut ours, theirs) = tokio::io::duplex(1 << 16);
    let _served = engine.door.serve(theirs, device());
    hello(&mut ours).await;
    for token in [token, Token::new("not-a-token")] {
        let outcome = call(&mut ours, 1, Some(token), Call::ModelsList).await;
        assert!(denied(&outcome).contains("app's token"));
    }
}

#[tokio::test]
async fn the_door_has_its_own_limit_and_keeps_no_place_for_the_shell() {
    let engine = engine(Limits {
        connections: 1,
        shell_reserve: 4,
        ..Limits::default()
    });
    let (mut first, theirs) = tokio::io::duplex(1 << 16);
    let _served = engine.door.serve(theirs, device());
    hello(&mut first).await;

    let (mut second, theirs) = tokio::io::duplex(1 << 16);
    let refused = engine.door.serve(theirs, device());
    match next(&mut second).await {
        Some(ServerMessage::Response {
            outcome: Outcome::Error(e),
            ..
        }) => assert_eq!(e.code, ErrorCode::TooLarge),
        other => panic!("expected too_large, got {other:?}"),
    }
    within("the refusal", refused).await.unwrap();
    assert!(next(&mut second).await.is_none(), "then closed");

    // The first is still served.
    let outcome = call(&mut first, 2, None, Call::SystemStatus).await;
    denied(&outcome);

    // Once it ends, its place is free again.
    drop(first);
    within("the first to end", _served).await.unwrap();
    let (mut third, theirs) = tokio::io::duplex(1 << 16);
    let _third = engine.door.serve(theirs, device());
    hello(&mut third).await;
}
