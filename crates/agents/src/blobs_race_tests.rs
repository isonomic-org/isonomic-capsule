// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sends, purges and stores that overlap, each step at a fixed point: a
//! send's host answer waits on a channel the test opens.

use tokio::sync::oneshot;

use super::*;
use test_support::bound::within;

/// A send of `handle` to `session` whose host answers `answer` once told
/// to. Returns when its links are held, with the go signal and its result.
async fn send_held(
    engine: &EngineBlobs,
    session: &'static str,
    handle: &str,
    answer: Result<(), HostError>,
) -> (
    oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<(), WireError>>,
) {
    let (held_tx, held_rx) = oneshot::channel();
    let (go_tx, go_rx) = oneshot::channel::<()>();
    let (engine, handles) = (engine.clone(), vec![handle.to_string()]);
    let task = tokio::spawn(async move {
        let host = async move {
            held_tx.send(()).unwrap();
            go_rx.await.unwrap();
            answer
        };
        linked(&engine, APP, session, handles, host).await
    });
    held_rx.await.unwrap();
    (go_tx, task)
}

async fn answer(go: oneshot::Sender<()>, task: tokio::task::JoinHandle<Result<(), WireError>>) {
    go.send(()).unwrap();
    let _ = within("the linked call to end", task).await.unwrap();
}

fn host_put(f: &Fixture, session: &str, bytes: &[u8]) -> BoxFuture<'static, String> {
    let made = f.engine.put(
        &AppId::new(APP),
        &SessionId::new(session),
        "text/plain",
        bytes.to_vec(),
    );
    Box::pin(async move { made.await.unwrap().as_str().to_string() })
}

fn exists(f: &Fixture, handle: &str) -> bool {
    let call = Call::BlobsInfo {
        handle: handle.to_string(),
    };
    let row = f.blobs.answer(Some(APP), call).is_ok();
    let file = f._dir.path().join("blobs").join(handle).exists();
    assert_eq!(row, file, "{handle}: the row and the file go together");
    row
}

#[tokio::test]
async fn a_refused_send_keeps_a_link_another_send_of_the_same_blob_holds() {
    let f = fixture(u64::MAX);
    // The refused send answers first, then last.
    for refused_first in [true, false] {
        let session = if refused_first { "s1" } else { "s2" };
        let handle = put(&f.blobs, Some(APP), b"a");
        let (go_a, a) = send_held(&f.engine, session, &handle, Err(HostError::SessionFailed)).await;
        let (go_b, b) = send_held(&f.engine, session, &handle, Ok(())).await;
        if refused_first {
            answer(go_a, a).await;
            assert_eq!(f.engine.sessions_of(&handle).await.unwrap(), [session]);
            answer(go_b, b).await;
        } else {
            answer(go_b, b).await;
            answer(go_a, a).await;
        }
        assert_eq!(f.engine.sessions_of(&handle).await.unwrap(), [session]);
    }
    assert_eq!(sends(&f.engine), 0);

    // Both refused: the second to answer removes the link.
    let handle = put(&f.blobs, Some(APP), b"b");
    let (go_a, a) = send_held(&f.engine, "s3", &handle, Err(HostError::SessionFailed)).await;
    let (go_b, b) = send_held(&f.engine, "s3", &handle, Err(HostError::SessionFailed)).await;
    answer(go_a, a).await;
    assert_eq!(f.engine.sessions_of(&handle).await.unwrap(), ["s3"]);
    answer(go_b, b).await;
    assert!(f.engine.sessions_of(&handle).await.unwrap().is_empty());
    assert_eq!(sends(&f.engine), 0);
}

#[tokio::test]
async fn a_send_linking_a_host_blob_comes_before_or_after_a_purge() {
    let f = fixture(u64::MAX);
    let purge = |s: &str| f.engine.delete_for(&[SessionId::new(s)]);

    // Linked from s2 before s1 is purged: the blob stays, and s2's purge
    // deletes it once the message was taken.
    let first = host_put(&f, "s1", b"a").await;
    let (go, task) = send_held(&f.engine, "s2", &first, Ok(())).await;
    assert_eq!(purge("s1").await.unwrap(), 0);
    answer(go, task).await;
    assert!(exists(&f, &first));
    assert_eq!(purge("s2").await.unwrap(), 1);
    assert!(!exists(&f, &first));

    // The same, but s2's send is refused: no session links the blob any
    // more, so the refusal deletes it.
    let second = host_put(&f, "s1", b"b").await;
    let (go, task) = send_held(&f.engine, "s2", &second, Err(HostError::SessionFailed)).await;
    assert_eq!(purge("s1").await.unwrap(), 0);
    assert!(exists(&f, &second));
    answer(go, task).await;
    assert!(!exists(&f, &second));

    // Purged first: the send answers `not_found` and links nothing.
    let third = host_put(&f, "s1", b"c").await;
    assert_eq!(purge("s1").await.unwrap(), 1);
    let host = async { panic!("the host is not asked") };
    let late = linked::<()>(&f.engine, APP, "s2", vec![third.clone()], host).await;
    assert_eq!(late.unwrap_err().code, ErrorCode::NotFound);
    assert!(links(&f.engine).is_empty());
    assert_eq!(sends(&f.engine), 0);

    // A rerun finds nothing left.
    assert_eq!(purge("s1").await.unwrap(), 0);
    assert_eq!(purge("s2").await.unwrap(), 0);
}

#[tokio::test]
async fn a_put_cut_short_after_its_first_step_is_still_purged() {
    let f = fixture(8);
    // A crash after the blob's row: its link is already there.
    let handle = f.engine.begin_put(APP, "s1", "text/plain", 8).unwrap();
    assert_eq!(links(&f.engine), vec![("s1".into(), handle.clone())]);
    let get = f.engine.get(&BlobId::new(handle.clone())).await;
    assert!(matches!(get, Err(StoreError::NotFound)), "{get:?}");
    let full = f.blobs.answer(
        Some(APP),
        Call::BlobsCreate {
            content_type: "text/plain".into(),
            size: 1,
        },
    );
    assert_eq!(full.unwrap_err().code, ErrorCode::TooLarge);

    assert_eq!(
        f.engine.delete_for(&[SessionId::new("s1")]).await.unwrap(),
        1
    );
    assert!(!exists(&f, &handle) && links(&f.engine).is_empty());
    host_put(&f, "s2", b"12345678").await;
}

#[tokio::test]
async fn a_blob_whose_other_write_fails_is_not_made_at_all() {
    let f = fixture(u64::MAX);
    let failing = |_: &Transaction, _: &str| Err(rusqlite::Error::InvalidQuery);
    let made = f
        .blobs
        .create_with(Some(APP), "text/plain".into(), 1, failing);
    assert_eq!(made.unwrap_err().code, ErrorCode::Internal);
    let rows: i64 = f
        .engine
        .store
        .read_blocking(|c| c.query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(rows, 0);
    let files = std::fs::read_dir(f._dir.path().join("blobs")).unwrap();
    assert_eq!(files.count(), 0);
}
