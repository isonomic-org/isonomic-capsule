// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `system.retry` over a real Unix socket, on the real supervisor with a
//! stand-in service: a service whose breaker tripped starts again, and its
//! outcome arrives as status events. No test waits on a timer: the stand-in
//! restarts with no backoff, and the limits only end a test that failed.

use std::path::Path;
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
