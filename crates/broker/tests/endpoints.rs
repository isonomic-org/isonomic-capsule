// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's two sockets. The window is the shell only on its own
//! socket; on the engine socket, where apps connect, a call without a
//! token is refused whatever it calls and a call with a token is that
//! app's. A call that waits, as a pairing's status does, lets the
//! connection go on, and ends with it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use broker::agents::BoxFuture;
use broker::{Apps, Blobs, Events, Limits, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile};
use isonomic_client::{unix_connector, Client, ClientError, Options};
use isonomic_proto::account::{PairingBegin, PairingPurpose, PairingSession, PairingStatus};
use isonomic_proto::io::{read_message, write_message};
use isonomic_proto::manifest::BlobAccess;
use isonomic_proto::{
    Bytes, Call, Capabilities, ClientMessage, ErrorCode, Manifest, Outcome, Reply, ServerMessage,
    WireError,
};

struct Engine {
    _dir: tempfile::TempDir,
    engine: PathBuf,
    window: PathBuf,
}

fn serve(limits: Limits, account: Arc<dyn broker::Account>) -> Engine {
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
        account,
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    };
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    let stop = std::future::pending();
    tokio::spawn(broker::serve_limited(
        bound,
        system,
        Arc::new(services),
        limits,
        stop,
    ));
    Engine {
        engine: paths.engine_socket(),
        window: paths.window_socket(),
        _dir: dir,
    }
}

fn manifest() -> Manifest {
    Manifest {
        id: "com.isonomic.notes".into(),
        name: "notes".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            blobs: Some(BlobAccess::default()),
            ..Default::default()
        },
        schemas: vec![],
    }
}

fn client(socket: &PathBuf, options: Options) -> Client {
    let runtime = tokio::runtime::Handle::current();
    Client::start(&runtime, unix_connector(socket), options)
}

fn blob() -> Call {
    Call::BlobsPut {
        content_type: "text/plain".into(),
        data: Bytes(b"hi".to_vec()),
    }
}

fn denied(answer: Result<Reply, ClientError>) {
    match answer {
        Err(ClientError::Engine(error)) if error.code == ErrorCode::CapabilityDenied => {}
        other => panic!("expected capability_denied, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_token_only_the_window_socket_is_the_shell() {
    let engine = serve(Limits::default(), Arc::new(broker::NoAccount));
    let window = client(&engine.window, Options::new("window"));
    let app = client(&engine.engine, Options::for_app("app"));

    // On the engine socket nothing is done without a token: no status, no
    // app granted, no shutdown, and none of what any app may call either.
    let grant = Call::AppsGrant {
        manifest: Box::new(manifest()),
    };
    for call in [Call::SystemStatus, grant, Call::SystemShutdown, blob()] {
        denied(app.call(call).await);
    }
    // The window goes on as the shell: the refused shutdown stopped nothing.
    window.status().await.unwrap();

    // An app's token is that app's on either socket.
    let token = window.grant(manifest()).await.unwrap();
    for own in [&window, &app] {
        let own = own.scoped(token.clone());
        assert!(matches!(own.call(blob()).await, Ok(Reply::Blob(_))));
        denied(own.call(Call::SystemStatus).await);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn apps_filling_the_engine_socket_leave_the_window_its_places() {
    let limits = Limits {
        connections: 2,
        shell_reserve: 1,
        ..Limits::default()
    };
    let engine = serve(limits, Arc::new(broker::NoAccount));
    let connect = || async {
        let mut stream = tokio::net::UnixStream::connect(&engine.engine)
            .await
            .unwrap();
        let hello = ClientMessage::Hello {
            versions: vec![0],
            client: "app".into(),
        };
        // One past the limit may be closed before its hello is written.
        let _ = write_message(&mut stream, &hello).await;
        let answer: Option<ServerMessage> = read_message(&mut stream).await.unwrap();
        (stream, answer)
    };
    let mut open = Vec::new();
    for _ in 0..2 {
        let (stream, answer) = connect().await;
        assert!(
            matches!(answer, Some(ServerMessage::Welcome { .. })),
            "{answer:?}"
        );
        open.push(stream);
    }
    // The next app is told the engine is full: it never gets the window's
    // place.
    let (_over, answer) = connect().await;
    let Some(ServerMessage::Response { id: 0, outcome }) = answer else {
        panic!("{answer:?}")
    };
    assert!(
        matches!(&outcome, Outcome::Error(e) if e.code == ErrorCode::TooLarge),
        "{outcome:?}"
    );
    // The window still connects.
    let window = client(&engine.window, Options::new("window"));
    window.status().await.unwrap();
}

/// Answers each account call at once, but a pairing's status, which waits
/// until it is dropped.
#[derive(Default)]
struct Pairings {
    waiting: AtomicUsize,
    dropped: Arc<AtomicUsize>,
}

struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl broker::Account for Pairings {
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, WireError>> {
        Box::pin(async move {
            if let Call::AccountWalletPairStatus(_) = call {
                let _counted = Counted(Arc::clone(&self.dropped));
                self.waiting.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<()>().await;
            }
            Ok(Reply::Done {})
        })
    }
}

async fn until(what: impl Fn() -> bool) {
    while !what() {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pairings_status_waits_beside_other_calls_and_ends_with_its_connection() {
    let pairings = Arc::new(Pairings::default());
    let engine = serve(Limits::default(), Arc::clone(&pairings) as _);
    let mut window = tokio::net::UnixStream::connect(&engine.window)
        .await
        .unwrap();
    let hello = ClientMessage::Hello {
        versions: vec![0],
        client: "window".into(),
    };
    write_message(&mut window, &hello).await.unwrap();
    let welcome: Option<ServerMessage> = read_message(&mut window).await.unwrap();
    assert!(matches!(welcome, Some(ServerMessage::Welcome { .. })));
    let session = "pair-1".to_string();
    let status = Call::AccountWalletPairStatus(PairingStatus {
        session: session.clone(),
        after: Some(1),
    });
    let cancel = Call::AccountWalletPairCancel(PairingSession { session });
    for (id, call) in [(1, status), (2, cancel)] {
        let request = ClientMessage::Request {
            id,
            token: None,
            call,
        };
        write_message(&mut window, &request).await.unwrap();
    }
    // The cancel is answered while the status waits.
    let answer: Option<ServerMessage> = read_message(&mut window).await.unwrap();
    assert!(
        matches!(answer, Some(ServerMessage::Response { id: 2, .. })),
        "{answer:?}"
    );
    until(|| pairings.waiting.load(Ordering::SeqCst) == 1).await;

    // An app may not begin one.
    let shell = client(&engine.window, Options::new("window"));
    let token = shell.grant(manifest()).await.unwrap();
    let begin = Call::AccountWalletPairBegin(PairingBegin {
        purpose: PairingPurpose::SignUp,
    });
    denied(shell.scoped(token).call(begin).await);

    // The window goes: its waiting status is dropped.
    drop(window);
    until(|| pairings.dropped.load(Ordering::SeqCst) == 1).await;
}
