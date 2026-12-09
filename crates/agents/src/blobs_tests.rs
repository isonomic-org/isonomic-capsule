// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

const APP: &str = "com.isonomic.notes";

struct Fixture {
    _dir: tempfile::TempDir,
    blobs: broker::Blobs,
    engine: EngineBlobs,
}

fn fixture(quota: u64) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("registry.db");
    let blobs = broker::Blobs::open(&dir.path().join("blobs"), &db)
        .unwrap()
        .with_quota(quota);
    let engine = EngineBlobs::new(blobs.clone(), Store::open(&db).unwrap());
    Fixture {
        _dir: dir,
        blobs,
        engine,
    }
}

fn put(blobs: &broker::Blobs, app: Option<&str>, bytes: &[u8]) -> String {
    let call = Call::BlobsPut {
        content_type: "text/plain".into(),
        data: Bytes(bytes.to_vec()),
    };
    match blobs.answer(app, call).unwrap() {
        Reply::Blob(info) => info.handle,
        other => panic!("{other:?}"),
    }
}

fn links(engine: &EngineBlobs) -> Vec<(String, String)> {
    engine
        .store
        .read_blocking(|conn| {
            let mut s = conn.prepare("SELECT session, handle FROM session_blobs ORDER BY rowid")?;
            let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })
        .unwrap()
}

#[tokio::test]
async fn the_link_is_written_before_the_send_and_removed_if_it_is_refused() {
    let f = fixture(u64::MAX);
    let (kept, new) = (
        put(&f.blobs, Some(APP), b"a"),
        put(&f.blobs, Some(APP), b"b"),
    );
    f.engine.link("s1", vec![kept.clone()]).await.unwrap();

    // The send sees both links in the registry.
    let seen = linked(&f.engine, "s1", vec![kept.clone(), new.clone()], async {
        Ok::<_, HostError>(links(&f.engine))
    })
    .await
    .unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");

    // A refused send removes only the links it made.
    f.engine.unlink("s1", vec![new.clone()]).await.unwrap();
    let refused = linked(&f.engine, "s1", vec![kept.clone(), new.clone()], async {
        assert_eq!(links(&f.engine).len(), 2);
        Err::<(), _>(HostError::SessionFailed)
    })
    .await
    .unwrap_err();
    assert_ne!(refused.code, ErrorCode::Internal);
    assert_eq!(links(&f.engine), vec![("s1".to_string(), kept)]);
}

#[tokio::test]
async fn only_a_whole_blob_an_app_owns_is_read() {
    let f = fixture(u64::MAX);
    let whole = put(&f.blobs, Some(APP), b"hello");
    f.engine.link("s1", vec![whole.clone()]).await.unwrap();
    let blob = f.engine.get(&BlobId::new(whole)).await.unwrap();
    assert_eq!(blob.owner.as_str(), APP);
    assert_eq!(blob.session.as_str(), "s1");
    assert_eq!(blob.media_type, "text/plain");
    assert_eq!(blob.bytes, b"hello");

    let shell = put(&f.blobs, None, b"the shell's");
    let half = match f.blobs.answer(
        Some(APP),
        Call::BlobsCreate {
            content_type: "text/plain".into(),
            size: 10,
        },
    ) {
        Ok(Reply::Blob(info)) => info.handle,
        other => panic!("{other:?}"),
    };
    for handle in [shell, half, "blob-unknown".to_string()] {
        let got = f.engine.get(&BlobId::new(handle.clone())).await;
        assert!(
            matches!(got, Err(StoreError::NotFound)),
            "{handle}: {got:?}"
        );
    }
}

#[tokio::test]
async fn a_blob_the_host_puts_is_the_apps_and_counts_in_its_quota() {
    let f = fixture(8);
    let app = AppId::new(APP);
    let id = f
        .engine
        .put(&app, &SessionId::new("s1"), "text/plain", b"12345".to_vec())
        .await
        .unwrap();
    assert_eq!(links(&f.engine), vec![("s1".into(), id.as_str().into())]);
    match f.blobs.answer(
        Some(APP),
        Call::BlobsInfo {
            handle: id.as_str().into(),
        },
    ) {
        Ok(Reply::Blob(info)) => assert!(info.complete() && info.size == 5),
        other => panic!("{other:?}"),
    }
    let over = f
        .engine
        .put(&app, &SessionId::new("s1"), "text/plain", b"6789".to_vec())
        .await;
    assert!(matches!(over, Err(StoreError::Backend(_))), "{over:?}");
    assert_eq!(links(&f.engine).len(), 1);
}

#[tokio::test]
async fn a_purge_deletes_no_blob_another_session_is_sent() {
    let f = fixture(u64::MAX);
    let (only, shared) = (
        put(&f.blobs, Some(APP), b"a"),
        put(&f.blobs, Some(APP), b"b"),
    );
    let alone = put(&f.blobs, Some(APP), b"c");
    f.engine
        .link("s1", vec![only.clone(), shared.clone()])
        .await
        .unwrap();
    f.engine.link("s2", vec![only.clone()]).await.unwrap();
    f.engine.link("s3", vec![shared.clone()]).await.unwrap();

    let ids = [SessionId::new("s1"), SessionId::new("s2")];
    assert_eq!(f.engine.delete_for(&ids).await.unwrap(), 1);
    assert_eq!(links(&f.engine), vec![("s3".into(), shared.clone())]);
    let info = |handle: &str| {
        f.blobs.answer(
            Some(APP),
            Call::BlobsInfo {
                handle: handle.into(),
            },
        )
    };
    assert_eq!(info(&only).unwrap_err().code, ErrorCode::UnknownBlob);
    assert!(info(&shared).is_ok() && info(&alone).is_ok());
}
