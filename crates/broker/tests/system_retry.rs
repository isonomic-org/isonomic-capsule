// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `system.retry` over a real Unix socket, on the real supervisor with a
//! stand-in service: a service whose breaker tripped starts again, and its
//! outcome arrives as status events. No test waits on a timer: the stand-in
//! restarts with no backoff, and the limits only end a test that failed.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use broker::{StackSystem, System};
use capsule_core::{FixedHardware, Profile, Tier};
use isonomic_proto::io::{read_message, write_message};
use isonomic_proto::{
    Call, ClientMessage, ErrorCode, Event, Outcome, Reply, ServerMessage, ServiceState,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

struct Client(UnixStream, u64);

impl Client {
    async fn greeted(socket: &Path) -> Self {
        let mut client = Self(UnixStream::connect(socket).await.unwrap(), 0);
        let hello = ClientMessage::Hello {
            versions: vec![0],
            client: "test".into(),
        };
        write_message(&mut client.0, &hello).await.unwrap();
        assert!(matches!(client.next().await, ServerMessage::Welcome { .. }));
        client
    }

    async fn next(&mut self) -> ServerMessage {
        let read = read_message::<_, ServerMessage>(&mut self.0);
        tokio::time::timeout(Duration::from_secs(30), read)
            .await
            .expect("no message within 30 s")
            .unwrap()
            .expect("connection closed")
    }

    async fn call(&mut self, call: Call) -> Outcome {
        self.1 += 1;
        let request = ClientMessage::Request {
            id: self.1,
            token: None,
            call,
        };
        write_message(&mut self.0, &request).await.unwrap();
        loop {
            match self.next().await {
                ServerMessage::Response { id, outcome } if id == self.1 => return outcome,
                ServerMessage::Event { .. } => continue,
                other => panic!("expected response {}, got {other:?}", self.1),
            }
        }
    }

    /// Read status events until `service` reaches `state`.
    async fn until(&mut self, state: ServiceState) {
        loop {
            if let ServerMessage::Event {
                event: Event::ServiceStatus(status),
                ..
            } = self.next().await
            {
                if status.state == state {
                    return;
                }
            }
        }
    }
}

/// A stand-in that fails at once until `ok` exists, then runs, with a
/// fake protocol server for its readiness probe.
async fn stand_in(dir: &Path) -> supervisor::ServiceConfig {
    let bin = dir.join("flaky-service");
    let body = format!(
        "#!/bin/sh\n[ -e {} ] || exit 1\nexec sleep 3600\n",
        dir.join("ok").display()
    );
    test_support::write_executable(&bin, body);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // The probe is answered only once the stand-in may run.
    let ok = dir.join("ok");
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let ok = ok.exists();
            tokio::spawn(async move {
                let _ = sock.read(&mut [0u8; 64]).await;
                if ok {
                    let _ = sock.write_all(b"+PONG\r\n").await;
                }
            });
        }
    });
    let mut config = supervisor::ServiceConfig::new("cache", bin);
    config.readiness = supervisor::Readiness::RedisPing;
    config.port = Some(port);
    config.probe_interval = Duration::from_millis(25);
    config.steady_probe_interval = Duration::from_secs(3600);
    config.backoff = |_| Duration::ZERO;
    config.stop_grace = Duration::from_secs(2);
    config
}

#[tokio::test(flavor = "multi_thread")]
async fn a_degraded_service_is_retried_and_others_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut stack = supervisor::Stack::new(None);
    let supervised = stack.add("cache", Tier::T1, stand_in(dir.path()).await);
    let stack = Arc::new(stack);
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(Arc::clone(&stack), None, hardware, Profile::Standard);
    assert!(
        stack.start_tier_0_1().await.is_err(),
        "the stand-in started"
    );
    assert_eq!(supervised.state(), capsule_core::ServiceState::Degraded);

    let engine = dir.path().join("run/engine.sock");
    let bound = broker::bind(&engine).unwrap();
    let socket = broker::window_beside(&engine);
    let services = broker::Services {
        apps: Arc::new(broker::Apps::new(
            registry::GrantStore::in_memory().unwrap(),
            broker::TokenKey::fixed([7; 32]),
        )),
        blobs: broker::Blobs::open(&dir.path().join("blobs"), &dir.path().join("registry.db"))
            .unwrap(),
        events: broker::Events::default(),
        sql: broker::Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    };
    tokio::spawn(broker::serve(bound, system.clone(), Arc::new(services)));
    let mut client = Client::greeted(&socket).await;

    let unknown = Call::SystemRetry {
        service: "nothing".into(),
    };
    match client.call(unknown).await {
        Outcome::Error(e) => assert_eq!(e.code, ErrorCode::UnknownService),
        other => panic!("{other:?}"),
    }

    // Degraded: the retry is accepted, and the service comes back.
    let subscribed = client.call(Call::SystemSubscribe).await;
    assert!(matches!(
        subscribed,
        Outcome::Result(Reply::Subscribed { .. })
    ));
    std::fs::write(dir.path().join("ok"), b"").unwrap();
    let retry = || Call::SystemRetry {
        service: "cache".into(),
    };
    assert!(matches!(
        client.call(retry()).await,
        Outcome::Result(Reply::Retrying {})
    ));
    client.until(ServiceState::Healthy).await;
    assert_eq!(system.status().aggregate, ServiceState::Healthy);

    // Healthy now: not degraded, so nothing to retry.
    match client.call(retry()).await {
        Outcome::Error(e) => assert_eq!(e.code, ErrorCode::NotDegraded),
        other => panic!("{other:?}"),
    }
    stack.shutdown().await;
}

/// A disk whose free space the test sets.
#[derive(Default)]
struct Disk(AtomicU64);

impl capsule_core::DiskSpace for Disk {
    fn available(&self, _: &Path) -> Option<u64> {
        Some(self.0.load(Ordering::SeqCst))
    }
}

/// A stand-in that tripped its breaker, under an engine that watches
/// `disk` for room.
async fn tripped(dir: &Path, disk: &Arc<Disk>) -> Tripped {
    let mut stack = supervisor::Stack::new(None);
    stack.add("cache", Tier::T1, stand_in(dir).await);
    let stack = Arc::new(stack);
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(Arc::clone(&stack), None, hardware, Profile::Standard);
    let disk: Arc<dyn capsule_core::DiskSpace> = disk.clone();
    let room = broker::Room::new(dir, disk).every(Duration::from_millis(10));
    system.retry_when_room(room.clone());
    assert!(
        stack.start_tier_0_1().await.is_err(),
        "the stand-in started"
    );
    Tripped {
        stack,
        room,
        _system: system,
    }
}

struct Tripped {
    stack: Arc<supervisor::Stack>,
    room: broker::Room,
    _system: Arc<StackSystem>,
}

/// Until the engine has read the disk for the trip and waits for room:
/// that reading must be the one set before, not the test's next.
async fn waiting(room: &broker::Room) {
    let read = async {
        while !room.is_waiting("cache") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), read)
        .await
        .expect("no wait for room within 30 s");
}

fn state(stack: &supervisor::Stack) -> capsule_core::ServiceState {
    stack.get("cache").unwrap().state()
}

/// Desktop #306: after space is freed the service comes back with no
/// `system.retry`, and not before.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_stopped_on_a_full_disk_starts_again_once_there_is_room() {
    let dir = tempfile::tempdir().unwrap();
    let disk = Arc::new(Disk::default());
    let Tripped {
        stack,
        room,
        _system,
    } = tripped(dir.path(), &disk).await;
    assert_eq!(state(&stack), capsule_core::ServiceState::Degraded);
    waiting(&room).await;

    // It could run now, but the disk is still too full to try.
    std::fs::write(dir.path().join("ok"), b"").unwrap();
    disk.0.store(broker::room::ROOM_AT - 1, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(state(&stack), capsule_core::ServiceState::Degraded);

    disk.0.store(broker::room::ROOM_AT, Ordering::SeqCst);
    let mut states = stack.get("cache").unwrap().subscribe();
    let healthy = states.wait_for(|s| *s == capsule_core::ServiceState::Healthy);
    tokio::time::timeout(Duration::from_secs(30), healthy)
        .await
        .expect("not started again within 30 s")
        .unwrap();
    stack.shutdown().await;
}

/// A service that stopped with a little room left waits for more to be
/// freed than was free then, so space it freed itself as it died does not
/// start it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_stopped_with_little_room_waits_for_more_to_be_freed() {
    let dir = tempfile::tempdir().unwrap();
    let then = broker::room::ROOM_AT - 1;
    let disk = Arc::new(Disk(AtomicU64::new(then)));
    let Tripped {
        stack,
        room,
        _system,
    } = tripped(dir.path(), &disk).await;
    waiting(&room).await;
    std::fs::write(dir.path().join("ok"), b"").unwrap();
    disk.0.store(broker::room::ROOM_AT, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(state(&stack), capsule_core::ServiceState::Degraded);

    disk.0.store(then + broker::room::FREED, Ordering::SeqCst);
    let mut states = stack.get("cache").unwrap().subscribe();
    let healthy = states.wait_for(|s| *s == capsule_core::ServiceState::Healthy);
    tokio::time::timeout(Duration::from_secs(30), healthy)
        .await
        .expect("not started again within 30 s")
        .unwrap();
    stack.shutdown().await;
}

/// Any other failure still waits for `system.retry`.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_stopped_with_room_on_disk_waits_for_retry() {
    let dir = tempfile::tempdir().unwrap();
    let disk = Arc::new(Disk(AtomicU64::new(broker::room::ROOM_AT)));
    let Tripped {
        stack,
        room,
        _system,
    } = tripped(dir.path(), &disk).await;
    std::fs::write(dir.path().join("ok"), b"").unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(state(&stack), capsule_core::ServiceState::Degraded);
    assert!(!room.is_waiting("cache"));
    stack.shutdown().await;
}
