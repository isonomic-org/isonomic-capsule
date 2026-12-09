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

fn sends(engine: &EngineBlobs) -> i64 {
    engine
        .store
        .read_blocking(|conn| {
            conn.query_row("SELECT COUNT(*) FROM session_blob_sends", [], |r| r.get(0))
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

    // A refused send removes only the links it made, and sees them all.
    let refused = linked(
        &f.engine,
        APP,
        "s1",
        vec![kept.clone(), new.clone()],
        async {
            assert_eq!(links(&f.engine).len(), 2);
            Err::<(), _>(HostError::SessionFailed)
        },
    )
    .await
    .unwrap_err();
    assert_ne!(refused.code, ErrorCode::Internal);
    assert_eq!(links(&f.engine), vec![("s1".to_string(), kept.clone())]);

    // A taken one keeps them, and leaves no send holding them.
    linked(&f.engine, APP, "s1", vec![new.clone()], async {
        Ok::<_, HostError>(())
    })
    .await
    .unwrap();
    assert_eq!(links(&f.engine).len(), 2);
    assert_eq!(sends(&f.engine), 0);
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
async fn a_purge_deletes_only_blobs_the_host_stored_that_no_other_session_links() {
    let f = fixture(u64::MAX);
    let app = AppId::new(APP);
    let host_put = |s: &'static str, bytes: &'static [u8]| {
        let engine = f.engine.clone();
        let app = app.clone();
        async move {
            let made = engine.put(&app, &SessionId::new(s), "text/plain", bytes.to_vec());
            made.await.unwrap().as_str().to_string()
        }
    };
    // The app's own blob, attached to a purged session.
    let own = put(&f.blobs, Some(APP), b"the app's");
    f.engine.link("s1", vec![own.clone()]).await.unwrap();
    // Blobs the host stored for purged sessions; one is also sent in s3.
    let (only, also_s2) = (host_put("s1", b"a").await, host_put("s2", b"b").await);
    let shared = host_put("s1", b"c").await;
    f.engine.link("s3", vec![shared.clone()]).await.unwrap();

    let ids = [SessionId::new("s1"), SessionId::new("s2")];
    assert_eq!(f.engine.delete_for(&ids).await.unwrap(), 2);
    assert_eq!(links(&f.engine), vec![("s3".into(), shared.clone())]);

    let info = |handle: &str| {
        let handle = handle.to_string();
        f.blobs.answer(Some(APP), Call::BlobsInfo { handle })
    };
    let file = |handle: &str| f._dir.path().join("blobs").join(handle);
    for gone in [&only, &also_s2] {
        assert_eq!(info(gone).unwrap_err().code, ErrorCode::UnknownBlob);
        assert!(!file(gone).exists(), "{gone}'s file is deleted");
    }
    assert!(info(&shared).is_ok() && file(&shared).exists());
    // The app still reads its own blob.
    let read = Call::BlobsGet {
        handle: own.clone(),
        offset: 0,
        length: None,
    };
    match f.blobs.answer(Some(APP), read) {
        Ok(Reply::BlobData { data, .. }) => assert_eq!(data.0, b"the app's"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn what_a_blob_is_comes_from_its_row_alone() {
    let f = fixture(u64::MAX);
    let whole = put(&f.blobs, Some(APP), b"hello");
    f.engine.link("s1", vec![whole.clone()]).await.unwrap();
    std::fs::remove_file(f._dir.path().join("blobs").join(&whole)).unwrap();
    let id = BlobId::new(whole);
    let meta = f.engine.meta(&id).await.unwrap();
    assert_eq!(meta.owner.as_str(), APP);
    assert_eq!(meta.session.as_str(), "s1");
    assert_eq!((meta.media_type.as_str(), meta.size), ("text/plain", 5));
    assert!(f.engine.get(&id).await.is_err(), "the bytes are gone");
    let shell = put(&f.blobs, None, b"the shell's");
    for handle in [shell, "blob-unknown".to_string()] {
        let got = f.engine.meta(&BlobId::new(handle.clone())).await;
        assert!(
            matches!(got, Err(StoreError::NotFound)),
            "{handle}: {got:?}"
        );
    }
}

#[tokio::test]
async fn a_refusal_is_given_even_when_letting_go_of_its_links_fails() {
    let f = fixture(u64::MAX);
    let new = put(&f.blobs, Some(APP), b"a");
    let store = f.engine.store.clone();
    let refused = linked(&f.engine, APP, "s1", vec![new], async move {
        // The cleanup's first write fails.
        let drop = |c: &mut rusqlite::Connection| c.execute("DROP TABLE session_blob_sends", []);
        store.write(drop).await.unwrap();
        Err::<(), _>(HostError::SessionFailed)
    })
    .await
    .unwrap_err();
    assert_eq!(refused, convert::error(HostError::SessionFailed));
}

#[tokio::test]
async fn at_start_unanswered_sends_are_forgotten_and_files_with_no_row_deleted() {
    let f = fixture(u64::MAX);
    let (kept, held) = (
        put(&f.blobs, Some(APP), b"a"),
        put(&f.blobs, Some(APP), b"b"),
    );
    f.engine.link("s1", vec![kept.clone()]).await.unwrap();
    // A send a crash left unanswered: its record and its link.
    f.engine.hold(APP, "s2", vec![held.clone()]).await.unwrap();
    assert_eq!(sends(&f.engine), 1);
    let dir = f._dir.path().join("blobs");
    let orphan = format!("blob-{}", "c".repeat(32));
    std::fs::write(dir.join(&orphan), b"left by a crash").unwrap();
    std::fs::write(dir.join("other"), b"not a blob file").unwrap();

    assert_eq!(f.engine.at_start().await.unwrap(), 1);
    assert_eq!(sends(&f.engine), 0);
    let mut kept_links = links(&f.engine);
    kept_links.sort();
    assert_eq!(
        kept_links,
        vec![("s1".into(), kept.clone()), ("s2".into(), held.clone())]
    );
    assert!(!dir.join(&orphan).exists());
    for name in [&kept, &held, &"other".to_string()] {
        assert!(dir.join(name).exists(), "{name} stays");
    }
}

#[path = "blobs_race_tests.rs"]
mod race;
