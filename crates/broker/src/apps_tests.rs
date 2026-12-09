// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use isonomic_proto::manifest::ModelAccess;
use isonomic_proto::Capabilities;

use super::*;
use test_support::bound::{join_within, spin_until, BOUND};

fn manifest() -> Manifest {
    Manifest {
        id: "com.isonomic.hello".into(),
        name: "Hello".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities::default(),
        schemas: vec![],
    }
}

fn apps(key: u8) -> Apps {
    Apps::new(GrantStore::in_memory().unwrap(), TokenKey::fixed([key; 32]))
}

#[test]
fn hmac_matches_the_published_test_vector() {
    // RFC 4231, test case 2, with the key zero-padded to 32 bytes: HMAC
    // pads short keys with zeros, so the result is the same.
    let mut key = [0u8; 32];
    key[..4].copy_from_slice(b"Jefe");
    let mac = TokenKey::fixed(key).mac(b"what do ya want for nothing?");
    assert_eq!(
        hex(&mac),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
}

#[test]
fn a_grant_yields_a_token_that_finds_the_manifest() {
    let apps = apps(1);
    let token = apps.grant(&manifest()).unwrap();
    assert_eq!(*apps.manifest(&token).unwrap(), manifest());
    assert!(!token.as_str().contains("hello"), "tokens are opaque");
    let forged = Token::new("tok-0000");
    assert_eq!(
        apps.manifest(&forged).unwrap_err().code,
        ErrorCode::UnknownToken
    );
}

#[test]
fn the_same_approval_gives_the_same_token_under_the_same_key_only() {
    let first = apps(1).grant(&manifest()).unwrap();
    assert_eq!(apps(1).grant(&manifest()).unwrap(), first);
    assert_ne!(apps(2).grant(&manifest()).unwrap(), first);

    let mut wider = manifest();
    wider.capabilities.models = Some(ModelAccess {
        any: true,
        ..Default::default()
    });
    assert_ne!(apps(1).grant(&wider).unwrap(), first);
}

#[test]
fn granting_again_keeps_earlier_tokens_on_the_new_manifest() {
    let apps = apps(1);
    let old = apps.grant(&manifest()).unwrap();
    let mut wider = manifest();
    wider.version = "0.2.0".into();
    wider.capabilities.models = Some(ModelAccess::default());
    let new = apps.grant(&wider).unwrap();
    assert_ne!(old, new);
    assert_eq!(*apps.manifest(&old).unwrap(), wider);
    assert_eq!(*apps.manifest(&new).unwrap(), wider);
}

#[test]
fn an_invalid_manifest_is_refused_and_nothing_is_recorded() {
    let apps = apps(1);
    let mut bad = manifest();
    bad.version = "1.2".into();
    let error = apps.grant(&bad).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidManifest);
    // The refused manifest's would-be token was never stored.
    assert_eq!(
        apps.manifest(&apps.token_for(&bad)).unwrap_err().code,
        ErrorCode::UnknownToken
    );
}

#[test]
fn the_key_is_created_once_user_only_and_then_reused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secrets/token.key");
    let first = TokenKey::load_or_create(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let files = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
    assert_eq!(files, 1, "no part-written key is left beside it");
    let again = TokenKey::load_or_create(&path).unwrap();
    assert_eq!(first.0, again.0);
    assert_eq!(format!("{first:?}"), "TokenKey(..)");

    std::fs::write(&path, b"short").unwrap();
    assert!(TokenKey::load_or_create(&path).is_err());
}

#[test]
fn creates_at_once_all_get_the_one_key_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secrets/token.key");
    let keys: Vec<_> = std::thread::scope(|s| {
        let made: Vec<_> = (0..8)
            .map(|_| s.spawn(|| TokenKey::load_or_create(&path).unwrap()))
            .collect();
        made.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let on_disk = std::fs::read(&path).unwrap();
    assert!(keys.iter().all(|k| k.0[..] == on_disk[..]));
    let files = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
    assert_eq!(files, 1, "no part-written key is left beside it");
}

#[test]
fn tokens_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("registry.db");
    let key = dir.path().join("secrets/token.key");
    let open = || {
        Apps::new(
            GrantStore::open(&db).unwrap(),
            TokenKey::load_or_create(&key).unwrap(),
        )
    };
    let token = open().grant(&manifest()).unwrap();
    let restarted = open();
    assert_eq!(*restarted.manifest(&token).unwrap(), manifest());
}

#[test]
fn the_shells_own_app_id_is_never_granted() {
    let apps = apps(1);
    let mut shell = manifest();
    shell.id = RESERVED_SHELL_ID.into();
    let error = apps.grant(&shell).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidManifest);
    assert!(error.message.contains("reserved"), "{}", error.message);
}

#[test]
fn a_token_resolves_from_memory_after_its_first_lookup() {
    let apps = apps(1);
    let token = apps.grant(&manifest()).unwrap();
    let first = apps.manifest(&token).unwrap();
    let again = apps.manifest(&token).unwrap();
    assert!(Arc::ptr_eq(&first, &again), "read and parsed once");
}

#[test]
fn an_approval_drops_what_was_kept_for_every_token() {
    let apps = apps(1);
    let old = apps.grant(&manifest()).unwrap();
    // Kept from before the app was approved again.
    let before = apps.manifest(&old).unwrap();
    assert_eq!(before.capabilities.models, None);

    let mut narrower = manifest();
    narrower.capabilities.models = Some(ModelAccess::default());
    let new = apps.grant(&narrower).unwrap();
    // The earlier token answers with the manifest as it stands now, at once.
    assert_eq!(*apps.manifest(&old).unwrap(), narrower);
    assert_eq!(*apps.manifest(&new).unwrap(), narrower);
}

#[test]
fn an_unknown_token_is_not_kept_and_works_once_it_is_issued() {
    let apps = apps(1);
    // The token this approval will yield, from another engine's same key.
    let token = self::apps(1).grant(&manifest()).unwrap();
    for _ in 0..2 {
        let unknown = apps.manifest(&token).unwrap_err();
        assert_eq!(unknown.code, ErrorCode::UnknownToken);
    }
    assert!(apps.resolved().manifests.is_empty());
    assert_eq!(apps.grant(&manifest()).unwrap(), token);
    assert_eq!(*apps.manifest(&token).unwrap(), manifest());
}

#[test]
fn a_refused_approval_changes_nothing_a_token_resolves_to() {
    let apps = apps(1);
    let token = apps.grant(&manifest()).unwrap();
    let mut bad = manifest();
    bad.id = RESERVED_SHELL_ID.into();
    assert!(apps.grant(&bad).is_err());
    assert_eq!(*apps.manifest(&token).unwrap(), manifest());
}

#[test]
fn no_lookup_answers_with_an_earlier_manifest_once_an_approval_is_done() {
    // Lookups race approvals from other threads. A lookup that read the
    // grants before an approval must not keep what it read after it.
    let dir = tempfile::tempdir().unwrap();
    let store = GrantStore::open(&dir.path().join("registry.db")).unwrap();
    let apps = Arc::new(Apps::new(store, TokenKey::fixed([7; 32])));
    let token = apps.grant(&manifest()).unwrap();
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let (apps, token, done) = (Arc::clone(&apps), token.clone(), Arc::clone(&done));
            std::thread::spawn(move || {
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    apps.manifest(&token).unwrap();
                }
            })
        })
        .collect();
    for round in 0..200 {
        let mut next = manifest();
        next.version = format!("0.{round}.0");
        apps.grant(&next).unwrap();
        // Twice: the second would answer from what a racing reader kept.
        assert_eq!(apps.manifest(&token).unwrap().version, next.version);
        assert_eq!(apps.manifest(&token).unwrap().version, next.version);
    }
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    for reader in readers {
        join_within("a reader to stop", reader);
    }
}

#[test]
fn a_schema_another_app_declared_is_refused_and_its_own_app_may_keep_it() {
    use isonomic_proto::manifest::Schema;
    let with = |id: &str, schemas: &[&str]| Manifest {
        id: id.into(),
        schemas: schemas
            .iter()
            .map(|s| Schema {
                name: s.to_string(),
            })
            .collect(),
        ..manifest()
    };
    let apps = apps(1);
    apps.grant(&with("com.isonomic.notes", &["notes"])).unwrap();

    // Another app may not declare it, and nothing of it is recorded.
    let squatter = with("com.isonomic.squat", &["mine", "notes"]);
    let error = apps.grant(&squatter).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidManifest);
    assert!(error.message.contains("notes"), "{error:?}");
    assert!(apps
        .manifests()
        .unwrap()
        .iter()
        .all(|m| m.id != squatter.id));

    // Its own app may grant again with it and more; the newer one is
    // refused to others too.
    let notes = with("com.isonomic.notes", &["notes", "more"]);
    apps.grant(&notes).unwrap();
    let error = apps
        .grant(&with("com.isonomic.squat", &["more"]))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidManifest);
}

#[test]
fn a_lookup_does_not_wait_on_an_approval_being_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let apps = Arc::new(Apps::new(
        GrantStore::open(&path).unwrap(),
        TokenKey::fixed([7; 32]),
    ));
    let token = apps.grant(&manifest()).unwrap();
    // The writer is busy with another write until told to go on.
    let store = registry::Store::open(&path).unwrap();
    let (held, holding) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        store.write_blocking(move |_| {
            held.send(()).unwrap();
            let _ = released.recv();
            Ok(())
        })
    });
    holding.recv_timeout(BOUND).expect("the write to be held");
    let before = apps.resolved().approvals;
    let granting = {
        let apps = Arc::clone(&apps);
        std::thread::spawn(move || {
            let mut next = manifest();
            next.version = "0.2.0".into();
            apps.grant(&next)
        })
    };
    // The approval has dropped what was kept and waits on its write.
    spin_until("the approval to drop what was kept", || {
        apps.resolved().approvals != before
    });
    assert_eq!(apps.manifest(&token).unwrap().version, "0.1.0");
    release.send(()).unwrap();
    join_within("the held write to end", holder).unwrap();
    join_within("the approval to be written", granting).unwrap();
    assert_eq!(apps.manifest(&token).unwrap().version, "0.2.0");
}

#[test]
fn grants_that_cannot_be_read_are_an_error_not_no_apps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let apps = Apps::new(GrantStore::open(&path).unwrap(), TokenKey::fixed([7; 32]));
    apps.grant(&manifest()).unwrap();
    registry::Store::open(&path)
        .unwrap()
        .write_blocking(|conn| conn.execute_batch("ALTER TABLE grants RENAME TO set_aside"))
        .unwrap();
    assert_eq!(apps.manifests().unwrap_err().code, ErrorCode::Internal);
    let mut other = manifest();
    other.id = "com.isonomic.other".into();
    assert_eq!(apps.grant(&other).unwrap_err().code, ErrorCode::Internal);
}
