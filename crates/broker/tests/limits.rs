// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine socket keeps to its limits over a real Unix socket: how many
//! connections it serves, per app and in all (with places kept for the
//! shell), how many subscriptions each caller on a connection holds, how long a started message may take to arrive, and
//! blob work from many callers at once. Small limits, so each is reached
//! quickly; the engine's own are the constants in `broker::limits`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use broker::{Apps, Blobs, Events, Limits, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile};
use isonomic_proto::io::{read_message, write_message};
use isonomic_proto::manifest::BlobAccess;
use isonomic_proto::{
    Bytes, Call, Capabilities, ClientMessage, ErrorCode, Manifest, Outcome, Reply, ServerMessage,
    Token, MAX_FRAME_BYTES,
};
use registry::GrantStore;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;

fn manifest(name: &str) -> Manifest {
    Manifest {
        id: format!("com.isonomic.limits.{name}"),
        name: name.into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            blobs: Some(BlobAccess::default()),
            ..Default::default()
        },
        schemas: vec![],
    }
}

/// A broker on a real socket under `limits`; the directory goes with it.
fn serve(limits: Limits) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    paths.create_dirs().unwrap();
    let services = Services {
        apps: Arc::new(Apps::new(
            GrantStore::open(&paths.registry_db()).unwrap(),
            TokenKey::fixed([5; 32]),
        )),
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
    };
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let engine = paths.engine_socket();
    let bound = broker::bind(&engine).unwrap();
    let socket = broker::window_beside(&engine);
    let stop = std::future::pending();
    let services = Arc::new(services);
    tokio::spawn(broker::serve_limited(bound, system, services, limits, stop));
    (dir, socket)
}

struct Conn(UnixStream, u64);

impl Conn {
    async fn open(socket: &PathBuf) -> Self {
        Self(UnixStream::connect(socket).await.unwrap(), 0)
    }

    async fn greeted(socket: &PathBuf) -> Self {
        let mut conn = Self::open(socket).await;
        let hello = ClientMessage::Hello {
            versions: vec![0],
            client: "limits".into(),
        };
        write_message(&mut conn.0, &hello).await.unwrap();
        let welcome = conn.next().await;
        assert!(
            matches!(welcome, Some(ServerMessage::Welcome { .. })),
            "{welcome:?}"
        );
        conn
    }

    /// The next message; `None` once the engine has closed the connection.
    /// No deadline of its own, so it works on a paused clock too.
    async fn next(&mut self) -> Option<ServerMessage> {
        read_message::<_, ServerMessage>(&mut self.0).await.ok()?
    }

    async fn call_as(&mut self, token: Option<Token>, call: Call) -> Outcome {
        self.1 += 1;
        let id = self.1;
        let request = ClientMessage::Request { id, token, call };
        write_message(&mut self.0, &request).await.unwrap();
        match self.next().await {
            Some(ServerMessage::Response { id: got, outcome }) if got == id => outcome,
            other => panic!("expected response {id}, got {other:?}"),
        }
    }

    async fn call(&mut self, call: Call) -> Outcome {
        self.call_as(None, call).await
    }

    async fn grant(&mut self, name: &str) -> Token {
        let manifest = Box::new(manifest(name));
        match self.call(Call::AppsGrant { manifest }).await {
            Outcome::Result(Reply::Granted { token, .. }) => token,
            other => panic!("{other:?}"),
        }
    }
}

fn too_large(outcome: Outcome) -> String {
    match outcome {
        Outcome::Error(error) if error.code == ErrorCode::TooLarge => error.message,
        other => panic!("expected too_large, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flood_of_connections_past_the_limit_is_told_and_closed() {
    // No places kept for the shell here; those are checked below.
    let (_dir, socket) = serve(Limits {
        connections: 4,
        shell_reserve: 0,
        ..Limits::default()
    });
    let mut open = Vec::new();
    for _ in 0..4 {
        open.push(Conn::greeted(&socket).await);
    }
    for _ in 0..8 {
        let mut over = Conn::open(&socket).await;
        let told = over.next().await;
        let Some(ServerMessage::Response { id: 0, outcome }) = told else {
            panic!("{told:?}")
        };
        assert!(too_large(outcome).contains("at most 4 connections"));
        assert!(
            over.next().await.is_none(),
            "a connection past the limit stayed open"
        );
    }
    // Those inside the limit go on being served.
    for conn in &mut open {
        let Outcome::Result(Reply::Status(_)) = conn.call(Call::SystemStatus).await else {
            panic!()
        };
    }
    // A closed one gives its place back. The engine sees the close on its
    // own task, so the new connection may take a few tries; the verdict
    // does not depend on how long they take.
    drop(open.pop());
    let mut served = false;
    for _ in 0..200 {
        let mut again = Conn::open(&socket).await;
        let hello = ClientMessage::Hello {
            versions: vec![0],
            client: "limits".into(),
        };
        // A connection refused while the old one is still counted may be
        // closed before the hello is written: try again.
        if write_message(&mut again.0, &hello).await.is_err() {
            tokio::task::yield_now().await;
            continue;
        }
        if matches!(again.next().await, Some(ServerMessage::Welcome { .. })) {
            served = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(served, "a freed place was never given back");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_app_may_hold_only_its_share_of_connections() {
    let (_dir, socket) = serve(Limits {
        connections_per_app: 2,
        ..Limits::default()
    });
    let mut shell = Conn::greeted(&socket).await;
    let token = shell.grant("busy").await;
    let other = shell.grant("other").await;
    let blob = || Call::BlobsPut {
        content_type: "text/plain".into(),
        data: Bytes(b"hi".to_vec()),
    };

    let mut first = Conn::greeted(&socket).await;
    let mut second = Conn::greeted(&socket).await;
    let mut third = Conn::greeted(&socket).await;
    for conn in [&mut first, &mut second] {
        let Outcome::Result(Reply::Blob(_)) = conn.call_as(Some(token.clone()), blob()).await
        else {
            panic!()
        };
    }
    let refused = too_large(third.call_as(Some(token.clone()), blob()).await);
    assert!(refused.contains("at most 2 connections"), "{refused}");
    // Calling again on a connection it already holds is no new connection.
    let Outcome::Result(Reply::Blob(_)) = first.call_as(Some(token), blob()).await else {
        panic!()
    };
    // The same connection still serves the shell and other apps.
    let Outcome::Result(Reply::Status(_)) = third.call(Call::SystemStatus).await else {
        panic!()
    };
    let Outcome::Result(Reply::Blob(_)) = third.call_as(Some(other), blob()).await else {
        panic!()
    };
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flood_of_subscriptions_stops_at_the_limit_and_ending_one_makes_room() {
    let (_dir, socket) = serve(Limits {
        subscriptions_per_caller: 3,
        ..Limits::default()
    });
    let mut conn = Conn::greeted(&socket).await;
    let mut subscriptions = Vec::new();
    for _ in 0..3 {
        match conn.call(Call::SystemSubscribe).await {
            Outcome::Result(Reply::Subscribed { subscription, .. }) => {
                subscriptions.push(subscription)
            }
            other => panic!("{other:?}"),
        }
    }
    for _ in 0..10 {
        let refused = too_large(conn.call(Call::SystemSubscribe).await);
        assert!(refused.contains("at most 3 subscriptions"), "{refused}");
    }
    // A second connection has limits of its own.
    let mut other = Conn::greeted(&socket).await;
    let Outcome::Result(Reply::Subscribed { .. }) = other.call(Call::SystemSubscribe).await else {
        panic!()
    };

    let subscription = subscriptions[0];
    let Outcome::Result(Reply::Unsubscribed {}) =
        conn.call(Call::SystemUnsubscribe { subscription }).await
    else {
        panic!()
    };
    let Outcome::Result(Reply::Subscribed { .. }) = conn.call(Call::SystemSubscribe).await else {
        panic!("ending a subscription made no room")
    };
}

fn listen() -> Call {
    Call::EventsSubscribe {
        topics: vec![],
        app: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_at_its_limit_leaves_the_shell_and_other_apps_their_room() {
    let (_dir, socket) = serve(Limits {
        subscriptions_per_caller: 2,
        ..Limits::default()
    });
    // The window's one connection, shared by the shell and its apps.
    let mut window = Conn::greeted(&socket).await;
    let busy = window.grant("busy").await;
    let quiet = window.grant("quiet").await;
    for _ in 0..2 {
        let Outcome::Result(Reply::Listening { .. }) =
            window.call_as(Some(busy.clone()), listen()).await
        else {
            panic!()
        };
    }
    for _ in 0..5 {
        let refused = too_large(window.call_as(Some(busy.clone()), listen()).await);
        assert!(
            refused.contains("an app may hold at most 2 subscriptions"),
            "{refused}"
        );
    }
    // The shell and the other app on the same connection still subscribe,
    // each up to its own limit.
    for _ in 0..2 {
        let Outcome::Result(Reply::Subscribed { .. }) = window.call(Call::SystemSubscribe).await
        else {
            panic!("the busy app used up the shell's subscriptions")
        };
        let Outcome::Result(Reply::Listening { .. }) =
            window.call_as(Some(quiet.clone()), listen()).await
        else {
            panic!("the busy app used up another app's subscriptions")
        };
    }
    let refused = too_large(window.call(Call::SystemSubscribe).await);
    assert!(
        refused.contains("the shell may hold at most 2"),
        "{refused}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn places_kept_for_the_shell_serve_only_the_shell() {
    let (_dir, socket) = serve(Limits {
        connections: 2,
        shell_reserve: 1,
        ..Limits::default()
    });
    let mut first = Conn::greeted(&socket).await;
    let token = first.grant("app").await;
    let _second = Conn::greeted(&socket).await;
    let blob = || Call::BlobsPut {
        content_type: "text/plain".into(),
        data: Bytes(b"hi".to_vec()),
    };

    // Every ordinary place is taken: the window still connects, and once
    // it has spoken as the shell its apps call on it as before.
    let mut window = Conn::greeted(&socket).await;
    let Outcome::Result(Reply::Status(_)) = window.call(Call::SystemStatus).await else {
        panic!()
    };
    let Outcome::Result(Reply::Blob(_)) = window.call_as(Some(token.clone()), blob()).await else {
        panic!()
    };
    // With the reserve taken too, the next connection is refused at once.
    let mut over = Conn::open(&socket).await;
    let Some(ServerMessage::Response { id: 0, outcome }) = over.next().await else {
        panic!()
    };
    assert!(too_large(outcome).contains("at most 2 connections"));

    // A connection on the reserve whose first request is an app's is
    // refused and closed. The engine sees the window close on its own
    // task, so the new connection may take a few tries.
    drop(window);
    let mut reserved = None;
    for _ in 0..200 {
        let mut again = Conn::open(&socket).await;
        let hello = ClientMessage::Hello {
            versions: vec![0],
            client: "limits".into(),
        };
        // A connection refused while the old one is still counted may be
        // closed before the hello is written: try again.
        if write_message(&mut again.0, &hello).await.is_err() {
            tokio::task::yield_now().await;
            continue;
        }
        if matches!(again.next().await, Some(ServerMessage::Welcome { .. })) {
            reserved = Some(again);
            break;
        }
        tokio::task::yield_now().await;
    }
    let mut reserved = reserved.expect("the shell's place was never given back");
    let refused = too_large(reserved.call_as(Some(token), blob()).await);
    assert!(refused.contains("at most 2 connections"), "{refused}");
    assert!(
        reserved.next().await.is_none(),
        "an app kept the shell's place"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_headers_with_bad_lengths_close_only_their_connection() {
    let (_dir, socket) = serve(Limits::default());
    let mut bystander = Conn::greeted(&socket).await;
    let headers: [&[u8]; 3] = [
        &u32::MAX.to_be_bytes(),
        &(MAX_FRAME_BYTES as u32 + 1).to_be_bytes(),
        // A whole frame's length, then the peer hangs up after two bytes.
        &[&(MAX_FRAME_BYTES as u32).to_be_bytes()[..], b"{}"].concat(),
    ];
    for header in headers {
        let mut conn = Conn::greeted(&socket).await;
        conn.0.write_all(header).await.unwrap();
        conn.0.shutdown().await.unwrap();
        assert!(
            conn.next().await.is_none(),
            "the engine kept a bad frame open"
        );
    }
    let Outcome::Result(Reply::Status(_)) = bystander.call(Call::SystemStatus).await else {
        panic!()
    };
}

#[tokio::test(start_paused = true)]
async fn a_message_that_stops_arriving_closes_its_connection_after_the_deadline() {
    let within = Duration::from_secs(30);
    let (_dir, socket) = serve(Limits {
        frame_read_timeout: within,
        ..Limits::default()
    });
    let mut idle = Conn::greeted(&socket).await;
    let mut slow = Conn::greeted(&socket).await;
    // Half a message, and then nothing.
    slow.0.write_all(&[0, 0, 0, 40, b'{']).await.unwrap();
    let started = tokio::time::Instant::now();
    assert!(
        slow.next().await.is_none(),
        "a stalled message held its connection"
    );
    // On the paused clock: not before the deadline.
    assert!(started.elapsed() >= within, "{:?}", started.elapsed());

    // A connection idle between messages for far longer is still served.
    tokio::time::sleep(within * 10).await;
    let Outcome::Result(Reply::Status(_)) = idle.call(Call::SystemStatus).await else {
        panic!()
    };
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_blob_calls_at_once_are_all_answered_a_few_at_a_time() {
    let (_dir, socket) = serve(Limits {
        blob_calls: 2,
        ..Limits::default()
    });
    let mut shell = Conn::greeted(&socket).await;
    let mut tasks = Vec::new();
    for app in 0..32u8 {
        let token = shell.grant(&format!("a{app}")).await;
        let socket = socket.clone();
        tasks.push(tokio::spawn(async move {
            let mut conn = Conn::greeted(&socket).await;
            let data = vec![app; 64 * 1024];
            let put = Call::BlobsPut {
                content_type: "application/octet-stream".into(),
                data: Bytes(data.clone()),
            };
            let Outcome::Result(Reply::Blob(info)) = conn.call_as(Some(token.clone()), put).await
            else {
                panic!("app {app} could not store its blob")
            };
            let get = Call::BlobsGet {
                handle: info.handle,
                offset: 0,
                length: None,
            };
            let Outcome::Result(Reply::BlobData { data: back, .. }) =
                conn.call_as(Some(token), get).await
            else {
                panic!("app {app} could not read its blob")
            };
            assert!(back.0 == data, "app {app} read back other bytes");
        }));
    }
    for task in tasks {
        test_support::bound::within("an app's blob calls", task)
            .await
            .unwrap();
    }
}
