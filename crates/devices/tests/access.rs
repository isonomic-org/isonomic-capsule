// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The access list: empty by default, one way, changed only by `allow`
//! and `revoke`, suspended after 30 days unseen, written before it is
//! published, and kept across a restart.

use std::collections::BTreeSet;
use std::sync::Arc;

use capsule_core::clock::ManualClock;
use devices::{Access, AccessError, AccessList, Change, Fingerprint, Role, SUSPEND_AFTER_SECS};
use registry::Store;
use test_support::bound::within;

const T0: i64 = 1_800_000_000;

fn fp(c: char) -> Fingerprint {
    Fingerprint::parse(&c.to_string().repeat(64)).unwrap()
}

fn apps() -> Vec<String> {
    vec!["com.isonomic.chat".into()]
}

fn list() -> (AccessList, Arc<ManualClock>, Store) {
    let store = Store::in_memory().unwrap();
    let clock = Arc::new(ManualClock::at(T0));
    (AccessList::new(store.clone(), clock.clone()), clock, store)
}

fn roles(r: &[Role]) -> BTreeSet<Role> {
    r.iter().copied().collect()
}

#[test]
fn a_fingerprint_is_64_lowercase_hex_characters() {
    assert!(Fingerprint::parse(&"0a".repeat(32)).is_ok());
    for bad in ["", "abc", &"A".repeat(64), &"g".repeat(64), &"a".repeat(65)] {
        assert!(matches!(
            Fingerprint::parse(bad),
            Err(AccessError::Fingerprint)
        ));
    }
}

#[test]
fn role_names_round_trip_and_approve_cannot_be_given_yet() {
    for role in Role::ALL {
        assert_eq!(Role::parse(role.name()), Some(role));
    }
    assert_eq!(Role::parse("shell"), None);
    assert!(Role::Control.grantable() && Role::Models.grantable());
    assert!(!Role::Approve.grantable());
}

#[tokio::test]
async fn the_list_is_empty_by_default_and_a_stranger_gets_nothing() {
    let (list, _, _) = list();
    assert!(list.list().await.unwrap().is_empty());
    assert_eq!(list.access(&fp('a')).await.unwrap(), Access::Unknown);
    assert_eq!(list.seen(&fp('a')).await.unwrap(), Access::Unknown);
    assert!(
        list.list().await.unwrap().is_empty(),
        "a stranger is not recorded"
    );
}

#[tokio::test]
async fn allow_gives_exactly_the_roles_named_and_can_change_them() {
    let (list, clock, _) = list();
    let entry = list
        .allow(&fp('a'), "Laptop", &[Role::Control], &apps())
        .await
        .unwrap();
    assert_eq!(entry.roles, roles(&[Role::Control]));
    assert_eq!((entry.added, entry.last_seen), (T0, Some(T0)));
    assert_eq!(
        list.access(&fp('a')).await.unwrap(),
        Access::Allowed {
            roles: roles(&[Role::Control]),
            apps: apps()
        }
    );

    clock.advance(10);
    let changed = list
        .allow(&fp('a'), "Work laptop", &[Role::Models, Role::Control], &[])
        .await
        .unwrap();
    assert_eq!(changed.roles, roles(&[Role::Control, Role::Models]));
    assert_eq!(changed.name, "Work laptop");
    assert!(changed.apps.is_empty());
    assert_eq!(changed.added, T0, "the first time it was allowed stays");

    // No roles is a valid answer: the entry stays, and gives nothing.
    let none = list.allow(&fp('a'), "Work laptop", &[], &[]).await.unwrap();
    assert!(none.roles.is_empty());
    assert_eq!(
        list.access(&fp('a')).await.unwrap(),
        Access::Allowed {
            roles: BTreeSet::new(),
            apps: vec![]
        }
    );
}

#[tokio::test]
async fn what_this_build_cannot_give_or_keep_is_refused_and_nothing_is_written() {
    let (list, _, _) = list();
    let device = fp('b');
    assert!(matches!(
        list.allow(&device, "Phone", &[Role::Approve], &apps())
            .await,
        Err(AccessError::NotGrantable(Role::Approve))
    ));
    for name in ["", "a\nb", &"n".repeat(65)] {
        assert!(matches!(
            list.allow(&device, name, &[Role::Control], &apps()).await,
            Err(AccessError::Name)
        ));
    }
    let too_many: Vec<String> = (0..33).map(|i| format!("com.isonomic.a{i}")).collect();
    for bad in [vec![String::new()], vec!["com isonomic".into()], too_many] {
        assert!(matches!(
            list.allow(&device, "Laptop", &[Role::Control], &bad).await,
            Err(AccessError::App)
        ));
    }
    assert!(list.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn access_is_per_device_and_revoke_clears_only_that_entry() {
    let (list, _, _) = list();
    list.allow(&fp('a'), "Laptop", &[Role::Control], &apps())
        .await
        .unwrap();
    list.allow(&fp('b'), "Desktop", &[Role::Models], &apps())
        .await
        .unwrap();
    assert!(list.revoke(&fp('a')).await.unwrap());
    assert!(!list.revoke(&fp('a')).await.unwrap(), "already gone");
    assert_eq!(list.access(&fp('a')).await.unwrap(), Access::Unknown);
    let left = list.list().await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].device, fp('b'));
}

#[tokio::test]
async fn a_device_unseen_for_30_days_is_suspended_until_it_is_allowed_again() {
    let (list, clock, _) = list();
    let device = fp('c');
    list.allow(&device, "Laptop", &[Role::Control], &apps())
        .await
        .unwrap();

    // Seen just inside the window: allowed, and the window starts again.
    clock.advance(SUSPEND_AFTER_SECS);
    assert!(matches!(
        list.seen(&device).await.unwrap(),
        Access::Allowed { .. }
    ));
    clock.advance(SUSPEND_AFTER_SECS);
    assert!(matches!(
        list.access(&device).await.unwrap(),
        Access::Allowed { .. }
    ));

    // One second past it: suspended, before any connection marks it so.
    clock.advance(1);
    assert_eq!(list.access(&device).await.unwrap(), Access::Suspended);
    let mut changes = list.changes();
    assert_eq!(list.seen(&device).await.unwrap(), Access::Suspended);
    assert_eq!(
        within("the suspension notice", changes.recv())
            .await
            .unwrap(),
        Change::Suspended(device.clone())
    );
    assert!(list.get(&device).await.unwrap().unwrap().suspended);

    // Connecting again does not lift it, and says so only once.
    assert_eq!(list.seen(&device).await.unwrap(), Access::Suspended);
    assert!(changes.try_recv().is_err());

    // A person allows it again here.
    list.allow(&device, "Laptop", &[Role::Control], &apps())
        .await
        .unwrap();
    assert!(matches!(
        list.seen(&device).await.unwrap(),
        Access::Allowed { .. }
    ));
}

#[tokio::test]
async fn every_change_is_in_the_registry_before_it_is_published() {
    let (list, _, store) = list();
    let mut changes = list.changes();
    let reader = AccessList::new(store, Arc::new(ManualClock::at(T0)));

    list.allow(&fp('d'), "Laptop", &[Role::Control], &apps())
        .await
        .unwrap();
    let Change::Allowed(entry) = within("the allow notice", changes.recv()).await.unwrap() else {
        panic!("expected an allow notice");
    };
    assert_eq!(reader.get(&fp('d')).await.unwrap(), Some(entry));

    list.revoke(&fp('d')).await.unwrap();
    assert_eq!(
        within("the revoke notice", changes.recv()).await.unwrap(),
        Change::Revoked(fp('d'))
    );
    assert_eq!(reader.get(&fp('d')).await.unwrap(), None);
}

#[tokio::test]
async fn the_list_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let clock = Arc::new(ManualClock::at(T0));
    {
        let list = AccessList::new(Store::open(&path).unwrap(), clock.clone());
        list.allow(&fp('e'), "Laptop", &[Role::Control, Role::Models], &apps())
            .await
            .unwrap();
    }
    let list = AccessList::new(Store::open(&path).unwrap(), clock);
    assert_eq!(
        list.access(&fp('e')).await.unwrap(),
        Access::Allowed {
            roles: roles(&[Role::Control, Role::Models]),
            apps: apps()
        }
    );
}

#[tokio::test]
async fn a_role_a_later_build_wrote_gives_nothing_here() {
    let (list, _, store) = list();
    store
        .write(|conn| {
            conn.execute(
                "INSERT INTO device_access (device, name, roles, apps, added, last_seen)
                 VALUES (?1, 'Laptop', 'control\nsomething-new', '', ?2, ?2)",
                rusqlite::params!["f".repeat(64), T0],
            )
        })
        .await
        .unwrap();
    assert_eq!(
        list.access(&fp('f')).await.unwrap(),
        Access::Allowed {
            roles: roles(&[Role::Control]),
            apps: vec![]
        }
    );
}
