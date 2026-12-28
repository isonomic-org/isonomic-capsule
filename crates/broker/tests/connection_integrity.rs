// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection never goes quiet on an open socket, and a subscription's
//! events never overtake its reply. Over a real Unix socket, with a fake
//! engine behind the broker.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use broker::System;
use isonomic_proto::io::{read_message, write_message};
use isonomic_proto::{
    Call, ClientMessage, ErrorCode, Event, HardwareProfile, Outcome, Reply, ServerMessage,
    ServiceState, ServiceStatus, SystemStatus, MAX_FRAME_BYTES,
};
use tokio::net::UnixStream;
use tokio::sync::broadcast;

fn service(name: String) -> ServiceStatus {
    ServiceStatus {
        name,
        tier: 1,
        state: ServiceState::Healthy,
        restart_count: 0,
        last_healthy_unix: None,
    }
}

struct Fake {
    changes: broadcast::Sender<ServiceStatus>,
    /// Set by a test: the next snapshot publishes a change and then holds
    /// the request until the client has read a message, or gives up.
    change_during_snapshot: AtomicBool,
    client_read: Mutex<mpsc::Receiver<()>>,
}

impl Fake {
    fn new() -> (Arc<Self>, mpsc::Sender<()>) {
        let (read, client_read) = mpsc::channel();
        let fake = Self {
            changes: broadcast::channel(16).0,
            change_during_snapshot: AtomicBool::new(false),
            client_read: Mutex::new(client_read),
        };
        (Arc::new(fake), read)
    }
}

impl System for Fake {
    fn status(&self) -> SystemStatus {
        if self.change_during_snapshot.swap(false, Ordering::SeqCst) {
            let _ = self.changes.send(service("cache".into()));
            // A forwarder that is already running delivers the change
            // now, and the client's read ends this wait at once. With no
            // forwarder yet nothing can arrive, and the wait only bounds
            // the test: its verdict does not depend on how long this is.
            // `block_in_place` hands this worker's queued tasks to another
            // thread, so a forwarder spawned by this request can run.
            let read = self.client_read.lock().unwrap();
            tokio::task::block_in_place(|| {
                let _ = read.recv_timeout(Duration::from_millis(250));
            });
        }
        SystemStatus {
            aggregate: ServiceState::Healthy,
            services: vec![service("postgres".into())],
            cold_start_ms: None,
        }
    }
    fn changes(&self) -> broadcast::Receiver<ServiceStatus> {
        self.changes.subscribe()
    }
    fn logs(&self, service: &str, _: usize) -> Option<Vec<String>> {
        // Two lines that together are larger than one frame.
        (service == "huge").then(|| vec!["x".repeat(MAX_FRAME_BYTES * 2 / 3); 2])
    }
    fn profile(&self) -> HardwareProfile {
        HardwareProfile {
            profile: "standard".into(),
            total_memory_bytes: 16 << 30,
            available_memory_bytes: 8 << 30,
        }
    }
    fn request_shutdown(&self) {}
}

struct Client(UnixStream, u64);

impl Client {
    async fn greeted(socket: &Path) -> Self {
        let mut client = Self(UnixStream::connect(socket).await.unwrap(), 0);
        let hello = ClientMessage::Hello {
            versions: vec![0],
            client: "test".into(),
        };
        write_message(&mut client.0, &hello).await.unwrap();
        assert!(matches!(
            client.next().await,
            Some(ServerMessage::Welcome { .. })
        ));
        client
    }
    /// The next message; `None` once the engine has closed the connection.
    async fn next(&mut self) -> Option<ServerMessage> {
        let read = read_message::<_, ServerMessage>(&mut self.0);
        tokio::time::timeout(Duration::from_secs(10), read)
            .await
            .expect("no message within 10 s")
            .unwrap()
    }
    async fn send(&mut self, call: Call) -> u64 {
        self.1 += 1;
        let request = ClientMessage::Request {
            id: self.1,
            token: None,
            call,
        };
        write_message(&mut self.0, &request).await.unwrap();
        self.1
    }
    async fn call(&mut self, call: Call) -> Outcome {
        let sent = self.send(call).await;
        match self.next().await {
            Some(ServerMessage::Response { id, outcome }) if id == sent => outcome,
            other => panic!("expected response {sent}, got {other:?}"),
        }
    }
}

async fn serve(system: Arc<dyn System>) -> (tempfile::TempDir, PathBuf) {
    let (dir, socket, _server) = serve_until(system, std::future::pending()).await;
    (dir, socket)
}

/// Serve until `stop` resolves; the accept loop's task comes back too.
async fn serve_until(
    system: Arc<dyn System>,
    stop: impl std::future::Future<Output = ()> + Send + 'static,
) -> (
    tempfile::TempDir,
    PathBuf,
    tokio::task::JoinHandle<broker::EngineLock>,
) {
    let dir = tempfile::tempdir().unwrap();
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
    let services = Arc::new(services);
    let server = tokio::spawn(broker::serve_until(bound, system, services, stop));
    (dir, socket, server)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_accept_loop_refuses_new_connections_and_serves_the_open_ones() {
    let (fake, _read) = Fake::new();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (_dir, socket, server) = serve_until(fake, async {
        let _ = stopped.await;
    })
    .await;
    let mut open = Client::greeted(&socket).await;
    let Outcome::Result(Reply::Status(_)) = open.call(Call::SystemStatus).await else {
        panic!()
    };

    stop.send(()).unwrap();
    // The loop is over: it hands back the single-engine lock.
    let lock = test_support::bound::within("the accept loop to end", server)
        .await
        .unwrap();

    // No new connection: the socket files are still there, and nothing
    // listens on them.
    for socket in [&socket, &socket.with_file_name("engine.sock")] {
        assert!(socket.exists());
        let refused = UnixStream::connect(socket).await.unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
    }
    // A second engine is still refused: the lock is held.
    assert!(matches!(
        broker::bind(&socket.with_file_name("engine.sock")),
        Err(broker::BindError::AlreadyRunning(_))
    ));

    // The connection that was open goes on being answered.
    for _ in 0..2 {
        let Outcome::Result(Reply::Status(status)) = open.call(Call::SystemStatus).await else {
            panic!("the open connection was not served after the stop")
        };
        assert_eq!(status.services.len(), 1);
    }
    drop(lock);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_too_large_to_frame_is_answered_with_an_error() {
    let (fake, _read) = Fake::new();
    let (_dir, socket) = serve(fake).await;
    let mut client = Client::greeted(&socket).await;

    let huge = Call::SystemLogs {
        service: "huge".into(),
        limit: None,
    };
    let Outcome::Error(error) = client.call(huge).await else {
        panic!("a reply larger than a frame was sent")
    };
    assert_eq!(error.code, ErrorCode::TooLarge, "{}", error.message);

    // The connection goes on answering.
    let Outcome::Result(Reply::Status(status)) = client.call(Call::SystemStatus).await else {
        panic!()
    };
    assert_eq!(status.services.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_too_large_to_frame_is_dropped_and_the_connection_goes_on() {
    let (fake, _read) = Fake::new();
    let (_dir, socket) = serve(fake.clone()).await;
    let mut client = Client::greeted(&socket).await;
    let Outcome::Result(Reply::Subscribed { .. }) = client.call(Call::SystemSubscribe).await else {
        panic!()
    };

    fake.changes
        .send(service("x".repeat(MAX_FRAME_BYTES + 1)))
        .unwrap();
    fake.changes.send(service("cache".into())).unwrap();
    // The change too large is left out; the next one arrives.
    match client.next().await {
        Some(ServerMessage::Event {
            event: Event::ServiceStatus(status),
            ..
        }) => assert_eq!(status.name, "cache"),
        other => panic!("expected the next change, got {other:?}"),
    }
    // And the connection goes on answering.
    let Outcome::Result(Reply::Status(_)) = client.call(Call::SystemStatus).await else {
        panic!()
    };
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_event_arrives_before_the_subscribed_reply() {
    let (fake, read) = Fake::new();
    let (_dir, socket) = serve(fake.clone()).await;
    let mut client = Client::greeted(&socket).await;

    // A change is published while the snapshot is taken: after the feed
    // began listening, before the reply is queued.
    fake.change_during_snapshot.store(true, Ordering::SeqCst);
    let sent = client.send(Call::SystemSubscribe).await;
    let first = client.next().await;
    let _ = read.send(());
    let subscription = match first {
        Some(ServerMessage::Response {
            id,
            outcome: Outcome::Result(Reply::Subscribed { subscription, .. }),
        }) if id == sent => subscription,
        other => panic!("the first message was not the subscribed reply: {other:?}"),
    };
    // And the change was not lost: it follows the reply.
    match client.next().await {
        Some(ServerMessage::Event {
            subscription: on,
            event: Event::ServiceStatus(status),
        }) => {
            assert_eq!(on, subscription);
            assert_eq!(status.name, "cache");
        }
        other => panic!("expected the change, got {other:?}"),
    }
}
