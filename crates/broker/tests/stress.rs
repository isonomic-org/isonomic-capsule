// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The broker under load, over a real Unix socket: many apps at once,
//! floods of connections, hostile frames, the largest blob, and an engine
//! killed with SIGKILL in the middle of blob writes.
//!
//! The quick ones run with `cargo test`. The heavy ones are ignored:
//!
//!     cargo test -p broker --test stress -- --ignored --test-threads=1
//!
//! `blob_writer_child` is not a test of its own: the kill test runs this
//! binary again with it as the child it kills.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile};
use isonomic_client::{unix_connector, Client, ClientError, Options};
use isonomic_proto::blobs::CHUNK_BYTES;
use isonomic_proto::io::{read_message, write_message};
use isonomic_proto::manifest::BlobAccess;
use isonomic_proto::{
    Bytes, Call, Capabilities, ClientMessage, ErrorCode, Manifest, Outcome, Reply, ServerMessage,
};
use registry::GrantStore;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;

const CHILD_ROLE: &str = "ISONOMIC_TEST_BLOB_WRITER";
/// The line the blob writer child prints after each acknowledged write.
const ACK: &str = "isonomic-test-blob-write-acked";

fn manifest(name: &str) -> Manifest {
    Manifest {
        id: format!("com.isonomic.stress.{name}"),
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

fn services(paths: &CapsulePaths) -> Services {
    Services {
        apps: Arc::new(Apps::new(
            GrantStore::open(&paths.registry_db()).unwrap(),
            TokenKey::fixed([9; 32]),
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
    }
}

/// A broker on a real socket in `dir`, the way the engine serves it.
fn serve(paths: &CapsulePaths) -> PathBuf {
    paths.create_dirs().unwrap();
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let engine = paths.engine_socket();
    let bound = broker::bind(&engine).unwrap();
    let socket = broker::window_beside(&engine);
    tokio::spawn(broker::serve(bound, system, Arc::new(services(paths))));
    socket
}

fn client(socket: &Path) -> Client {
    Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(socket),
        Options::new("stress"),
    )
}

/// Bytes that differ per blob and per position, so a misplaced chunk shows.
fn pattern(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

async fn greeted(socket: &Path) -> UnixStream {
    let mut stream = UnixStream::connect(socket).await.unwrap();
    let hello = ClientMessage::Hello {
        versions: vec![0],
        client: "raw".into(),
    };
    write_message(&mut stream, &hello).await.unwrap();
    let welcome = read_message::<_, ServerMessage>(&mut stream).await.unwrap();
    assert!(matches!(welcome, Some(ServerMessage::Welcome { .. })));
    stream
}

async fn status_over(stream: &mut UnixStream, id: u64) -> Outcome {
    let request = ClientMessage::Request {
        id,
        token: None,
        call: Call::SystemStatus,
    };
    write_message(stream, &request).await.unwrap();
    let read = read_message::<_, ServerMessage>(stream);
    match tokio::time::timeout(Duration::from_secs(10), read).await {
        Ok(Ok(Some(ServerMessage::Response { id: got, outcome }))) if got == id => outcome,
        other => panic!("no reply to {id}: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_apps_store_and_read_their_own_blobs_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let socket = serve(&paths);
    let shell = client(&socket);

    let mut tasks = Vec::new();
    for app in 0..24u64 {
        let token = shell.grant(manifest(&format!("a{app}"))).await.unwrap();
        let scoped = shell.scoped(token);
        tasks.push(tokio::spawn(async move {
            let mut handles = Vec::new();
            for round in 0..8u64 {
                let bytes = pattern(app * 100 + round, 1000 + (round as usize) * 777);
                let info = scoped.blobs().put("application/octet-stream", &bytes).await;
                let info = info.unwrap();
                let (_, back) = scoped.blobs().get(&info.handle).await.unwrap();
                assert_eq!(back, bytes, "app {app} round {round} read back other bytes");
                handles.push(info.handle);
            }
            handles
        }));
    }
    let mut all = Vec::new();
    for task in tasks {
        all.push(
            test_support::bound::within("an app's blobs to be stored", task)
                .await
                .unwrap(),
        );
    }
    // No app reaches another's blob: it answers as unknown.
    let stranger = shell.scoped(shell.grant(manifest("stranger")).await.unwrap());
    for handles in &all {
        let refused = stranger.blobs().info(&handles[0]).await;
        match refused {
            Err(ClientError::Engine(e)) => assert_eq!(e.code, ErrorCode::UnknownBlob),
            other => panic!("another app's blob answered: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_flood_of_connections_is_served_and_leaves_the_broker_serving() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let socket = serve(&paths);

    let mut tasks = Vec::new();
    for c in 0..128u64 {
        let socket = socket.clone();
        tasks.push(tokio::spawn(async move {
            let mut stream = greeted(&socket).await;
            for i in 0..16u64 {
                let outcome = status_over(&mut stream, c * 1000 + i).await;
                assert!(matches!(outcome, Outcome::Result(Reply::Status(_))));
            }
        }));
    }
    // Meanwhile: connections that never say hello, that close at once, and
    // that send half a frame and hang up.
    for i in 0..64u8 {
        let socket = socket.clone();
        tasks.push(tokio::spawn(async move {
            let mut stream = UnixStream::connect(&socket).await.unwrap();
            match i % 3 {
                0 => {}
                1 => stream.write_all(&[0, 0, 1]).await.unwrap(),
                _ => {
                    let _ = stream.write_all(&[0, 0, 0, 40, b'{']).await;
                }
            }
        }));
    }
    for task in tasks {
        test_support::bound::within("a broken connection to be sent", task)
            .await
            .unwrap();
    }
    let mut stream = greeted(&socket).await;
    assert!(matches!(
        status_over(&mut stream, 1).await,
        Outcome::Result(Reply::Status(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hostile_frames_end_only_their_own_connection() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let socket = serve(&paths);
    let mut bystander = greeted(&socket).await;

    let frames: Vec<Vec<u8>> = vec![
        // A length far past the frame limit.
        u32::MAX.to_be_bytes().to_vec(),
        // A frame of bytes that are not a message.
        [&8u32.to_be_bytes()[..], &[0xff; 8]].concat(),
        // A request before any hello.
        {
            let body = br#"{"type":"request","id":1,"call":{"method":"system.status"}}"#;
            [&(body.len() as u32).to_be_bytes()[..], body].concat()
        },
    ];
    for frame in frames {
        let mut stream = UnixStream::connect(&socket).await.unwrap();
        let _ = stream.write_all(&frame).await;
        // The engine answers or closes; it never hangs on a bad frame.
        let read = read_message::<_, ServerMessage>(&mut stream);
        let ended = tokio::time::timeout(Duration::from_secs(10), read).await;
        assert!(ended.is_ok(), "the engine went quiet on a hostile frame");
    }
    assert!(matches!(
        status_over(&mut bystander, 7).await,
        Outcome::Result(Reply::Status(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blob_of_many_chunks_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let socket = serve(&paths);
    let shell = client(&socket);
    let app = shell.scoped(shell.grant(manifest("chunks")).await.unwrap());
    let bytes = pattern(7, (CHUNK_BYTES * 4 + 3) as usize);
    let info = app.blobs().put("application/octet-stream", &bytes).await;
    let (_, back) = app.blobs().get(&info.unwrap().handle).await.unwrap();
    assert!(back == bytes, "a chunked blob read back other bytes");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "heavy: about 90 s in a debug build; see the module docs"]
async fn the_largest_blob_round_trips_and_one_byte_more_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let socket = serve(&paths);
    let shell = client(&socket);
    let app = shell.scoped(shell.grant(manifest("big")).await.unwrap());

    let limit = broker::blobs::DEFAULT_LIMIT as usize;
    let bytes = pattern(42, limit);
    let started = Instant::now();
    let info = app.blobs().put("application/octet-stream", &bytes).await;
    let info = info.unwrap();
    assert_eq!(info.written, limit as u64);
    let (_, back) = app.blobs().get(&info.handle).await.unwrap();
    assert_eq!(Sha256::digest(&back), Sha256::digest(&bytes));
    println!("64 MiB in and out in {:?}", started.elapsed());

    let over = app
        .call(Call::BlobsCreate {
            content_type: "application/octet-stream".into(),
            size: limit as u64 + 1,
        })
        .await;
    match over {
        Err(ClientError::Engine(e)) => assert_eq!(e.code, ErrorCode::TooLarge),
        other => panic!("a blob past the limit was created: {other:?}"),
    }
    // A chunk past CHUNK_BYTES in one write is refused too.
    let created = app
        .call(Call::BlobsCreate {
            content_type: "application/octet-stream".into(),
            size: CHUNK_BYTES * 2,
        })
        .await;
    let Ok(Reply::Blob(created)) = created else {
        panic!("{created:?}")
    };
    let write = app
        .call(Call::BlobsWrite {
            handle: created.handle,
            offset: 0,
            data: Bytes(vec![1; CHUNK_BYTES as usize + 1]),
        })
        .await;
    assert!(write.is_err(), "a write past one chunk was taken");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "heavy: 64 apps writing large blobs at once; see the module docs"]
async fn many_apps_write_large_blobs_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let socket = serve(&paths);
    let shell = client(&socket);
    let started = Instant::now();
    let mut tasks = Vec::new();
    for app in 0..64u64 {
        let token = shell.grant(manifest(&format!("w{app}"))).await.unwrap();
        let scoped = shell.scoped(token);
        tasks.push(tokio::spawn(async move {
            let bytes = pattern(app, 4 << 20);
            let info = scoped.blobs().put("application/octet-stream", &bytes).await;
            let (_, back) = scoped.blobs().get(&info.unwrap().handle).await.unwrap();
            assert!(back == bytes, "app {app} read back other bytes");
        }));
    }
    for task in tasks {
        test_support::bound::within("an app's blob to go in and out", task)
            .await
            .unwrap();
    }
    println!("64 apps x 4 MiB in and out in {:?}", started.elapsed());
}

/// Writes blobs chunk by chunk, forever, until it is killed. Each blob's
/// bytes come from its index, which is its content type, so the parent
/// can check what survived.
#[test]
#[ignore = "the child of the kill test"]
fn blob_writer_child() {
    let Some(root) = std::env::var_os(CHILD_ROLE) else {
        return;
    };
    let paths = CapsulePaths::new(Path::new(&root));
    let blobs = Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap();
    for index in 0u64.. {
        let size = CHUNK_BYTES * 3 + 17;
        let bytes = pattern(index, size as usize);
        let created = blobs.answer(
            None,
            Call::BlobsCreate {
                content_type: index.to_string(),
                size,
            },
        );
        let Ok(Reply::Blob(info)) = created else {
            panic!("{created:?}")
        };
        for (n, chunk) in bytes.chunks(CHUNK_BYTES as usize).enumerate() {
            let write = Call::BlobsWrite {
                handle: info.handle.clone(),
                offset: n as u64 * CHUNK_BYTES,
                data: Bytes(chunk.to_vec()),
            };
            blobs.answer(None, write).unwrap();
            // One line per acknowledged write; the parent counts them.
            println!("{ACK}");
        }
    }
}

/// Every blob row the registry holds after a SIGKILL tells the truth: its
/// `written` bytes are on disk and correct, and a write resumes at it.
fn check_after_kill(paths: &CapsulePaths) -> (usize, usize) {
    let conn = rusqlite::Connection::open(paths.registry_db()).unwrap();
    let rows: Vec<(String, String, u64, u64)> = conn
        .prepare("SELECT handle, content_type, size, written FROM blobs")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(conn);
    let blobs = Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap();
    let (mut complete, mut partial) = (0, 0);
    for (handle, kind, size, written) in rows {
        let expected = pattern(kind.parse().unwrap(), size as usize);
        let on_disk = std::fs::read(paths.blobs_dir().join(&handle)).unwrap();
        assert!(
            on_disk.len() as u64 >= written,
            "{handle}: fewer bytes than counted"
        );
        assert_eq!(&on_disk[..written as usize], &expected[..written as usize]);
        if written == size {
            complete += 1;
            continue;
        }
        partial += 1;
        // Resume where the row says, the way a client would.
        let mut offset = written;
        while offset < size {
            let end = (offset + CHUNK_BYTES).min(size);
            let write = Call::BlobsWrite {
                handle: handle.clone(),
                offset,
                data: Bytes(expected[offset as usize..end as usize].to_vec()),
            };
            blobs.answer(None, write).unwrap();
            offset = end;
        }
        let get = Call::BlobsGet {
            handle: handle.clone(),
            offset: 0,
            length: Some(size),
        };
        let Ok(Reply::BlobData { data, .. }) = blobs.answer(None, get) else {
            panic!("a resumed blob does not read back")
        };
        assert_eq!(data.0.len() as u64, size.min(CHUNK_BYTES));
        assert_eq!(&data.0[..], &expected[..data.0.len()]);
    }
    (complete, partial)
}

#[test]
fn an_engine_killed_mid_write_keeps_every_counted_blob_byte() {
    let rounds: usize = std::env::var("ISONOMIC_TEST_KILL_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(3);
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    paths.create_dirs().unwrap();
    let exe = std::env::current_exe().unwrap();
    for round in 0..rounds {
        let mut child = std::process::Command::new(&exe)
            .args(["--exact", "blob_writer_child", "--ignored", "--nocapture"])
            .env_clear()
            .env(CHILD_ROLE, dir.path())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // Kill after a set number of acknowledged writes, not after a
        // time: a blob is four writes, so most rounds land mid-blob.
        let target = 6 + 5 * round;
        let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let acked = std::io::BufRead::lines(stdout)
            .map(Result::unwrap)
            .filter(|line| line == ACK)
            .take(target)
            .count();
        assert_eq!(acked, target, "round {round}: the child stopped early");
        child.kill().unwrap(); // SIGKILL
        child.wait().unwrap();
        let (complete, partial) = check_after_kill(&paths);
        assert!(complete + partial > 0, "round {round}: no blob checked");
        println!("round {round}: {complete} complete, {partial} resumed");
    }
}
