// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The desktop's secret service as the engine's secret store, against a
//! stand-in service on a socket in a temporary folder.

#![cfg(unix)]

mod fake;

use fake::{Fake, Lock};
use vault::{SecretService, Vault, Waits, LOCKED, NOT_ANSWERING};

fn open(fake: &Fake) -> SecretService {
    SecretService::open(&fake.address()).unwrap()
}

#[test]
fn a_secret_set_is_got_back_and_kept_as_an_item() {
    let fake = Fake::start();
    let vault = open(&fake);
    assert_eq!(vault.get("github:token").unwrap(), None);
    vault.set("github:token", b"s3cret").unwrap();
    assert_eq!(
        vault.get("github:token").unwrap().as_deref(),
        Some(&b"s3cret"[..])
    );
    let state = fake.state();
    let [item] = state.items.as_slice() else {
        panic!("one item is kept");
    };
    assert_eq!(item.label, "Isonomic: github:token");
    assert_eq!(item.content_type, "application/octet-stream");
    let attributes: Vec<_> = item.attributes.iter().collect();
    assert_eq!(
        format!("{attributes:?}"),
        r#"[("account", "github:token"), ("service", "com.isonomic.connections")]"#
    );
    // On the collection the default alias names.
    assert_eq!(state.created_on, [fake::COLLECTION]);
}

#[test]
fn the_ids_secrets_are_kept_under_the_identity_names_apart_from_the_connections() {
    let fake = Fake::start();
    let id =
        SecretService::open_under(&fake.address(), vault::Keychain::IDENTITY, Waits::default())
            .unwrap();
    let connections = open(&fake);
    id.set("seed", b"id").unwrap();
    connections.set("seed", b"connections").unwrap();
    assert_eq!(id.get("seed").unwrap().as_deref(), Some(&b"id"[..]));
    assert_eq!(
        connections.get("seed").unwrap().as_deref(),
        Some(&b"connections"[..])
    );
    let state = fake.state();
    let found = state
        .items
        .iter()
        .find(|i| i.attributes.get("service").map(String::as_str) == Some("isonomic-id"));
    let attributes: Vec<_> = found
        .expect("an item under isonomic-id")
        .attributes
        .iter()
        .collect();
    assert_eq!(
        format!("{attributes:?}"),
        r#"[("account", "isonomic-id:seed"), ("service", "isonomic-id")]"#
    );
    drop(state);
    id.delete("seed").unwrap();
    assert_eq!(
        connections.get("seed").unwrap().as_deref(),
        Some(&b"connections"[..])
    );
}

#[test]
fn a_secret_outlives_the_connection_that_kept_it() {
    let fake = Fake::start();
    open(&fake).set("a", b"kept").unwrap();
    assert_eq!(open(&fake).get("a").unwrap().as_deref(), Some(&b"kept"[..]));
}

#[test]
fn set_replaces_what_was_kept() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.set("a", b"one").unwrap();
    vault.set("a", b"two").unwrap();
    assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"two"[..]));
    assert_eq!(fake.state().items.len(), 1);
}

#[test]
fn delete_forgets_and_deleting_nothing_is_fine() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.delete("a").unwrap();
    vault.set("a", b"one").unwrap();
    vault.delete("a").unwrap();
    assert_eq!(vault.get("a").unwrap(), None);
    vault.delete("a").unwrap();
    assert!(fake.state().items.is_empty());
}

#[test]
fn delete_removes_every_item_kept_under_the_name() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.set("a", b"one").unwrap();
    vault.set("b", b"other").unwrap();
    {
        // A second item with the same attributes, as another writer or an
        // older service could have left.
        let mut state = fake.state();
        let mut twin = state.items[0].clone();
        twin.path.push_str("-twin");
        state.items.push(twin);
    }
    vault.delete("a").unwrap();
    assert_eq!(vault.get("a").unwrap(), None);
    assert_eq!(fake.state().items.len(), 1);
    assert_eq!(vault.get("b").unwrap().as_deref(), Some(&b"other"[..]));
}

#[test]
fn a_second_put_once_is_refused_and_keeps_the_first() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.put_once("seed", b"first").unwrap();
    let refused = vault.put_once("seed", b"second").unwrap_err();
    assert_eq!(refused, "seed is already kept");
    assert_eq!(vault.get("seed").unwrap().as_deref(), Some(&b"first"[..]));
}

#[test]
fn two_names_are_kept_apart() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.set("a:token", b"one").unwrap();
    vault.set("a:sign-in", b"two").unwrap();
    assert_eq!(vault.get("a:token").unwrap().as_deref(), Some(&b"one"[..]));
    assert_eq!(
        vault.get("a:sign-in").unwrap().as_deref(),
        Some(&b"two"[..])
    );
    vault.delete("a:token").unwrap();
    assert_eq!(vault.get("a:token").unwrap(), None);
    assert_eq!(
        vault.get("a:sign-in").unwrap().as_deref(),
        Some(&b"two"[..])
    );
}

#[test]
fn a_secret_is_any_bytes() {
    let fake = Fake::start();
    let vault = open(&fake);
    let every: Vec<u8> = (0..=255).collect();
    for value in [&b""[..], &[0, 0, 0], &[0xff, 0xfe, 0, b'a', 0x80], &every] {
        vault.set("bytes", value).unwrap();
        assert_eq!(vault.get("bytes").unwrap().as_deref(), Some(value));
    }
}

#[test]
fn a_locked_key_store_is_refused_in_plain_words() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.set("a", b"one").unwrap();
    fake.state().lock = Some(Lock::Prompt);
    assert_eq!(LOCKED, "the key store is locked: unlock it, then try again");
    assert_eq!(vault.get("a").unwrap_err(), LOCKED);
    assert_eq!(vault.set("a", b"two").unwrap_err(), LOCKED);
    assert_eq!(vault.delete("a").unwrap_err(), LOCKED);
    assert_eq!(vault.put_once("a", b"two").unwrap_err(), LOCKED);
    // The prompt was named and never run.
    assert!(fake.called("Unlock") >= 1);
    assert_eq!(fake.called("Prompt"), 0);
    // Once the person has unlocked it, the same store answers again.
    fake.state().lock = None;
    assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"one"[..]));
}

#[test]
fn a_key_store_that_unlocks_without_asking_is_used() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.set("a", b"one").unwrap();
    fake.state().lock = Some(Lock::Opens);
    assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"one"[..]));
    assert_eq!(fake.called("Unlock"), 1);
}

#[test]
fn a_locked_error_reply_is_the_same_plain_words() {
    let fake = Fake::start();
    let vault = open(&fake);
    fake.state().fail = Some(("CreateItem", "org.freedesktop.Secret.Error.IsLocked"));
    assert_eq!(vault.set("a", b"one").unwrap_err(), LOCKED);
}

#[test]
fn an_error_reply_is_passed_on_with_its_name_and_never_the_secret() {
    let fake = Fake::start();
    let vault = open(&fake);
    fake.state().fail = Some(("CreateItem", "org.example.Error.Full"));
    let refused = vault.set("a", b"hunter2-value").unwrap_err();
    assert_eq!(
        refused,
        "the desktop's secret service answered org.example.Error.Full: told to fail"
    );
    assert!(!refused.contains("hunter2"));
    fake.state().fail = Some(("SearchItems", "org.example.Error.Busy"));
    let refused = vault.get("a").unwrap_err();
    assert!(refused.contains("org.example.Error.Busy"), "{refused}");
    // The connection is still good after an error reply.
    fake.state().fail = None;
    vault.set("a", b"one").unwrap();
    assert_eq!(fake.state().connections, 1);
    assert!(!format!("{vault:?}").contains("one"));
}

#[test]
fn a_dropped_connection_is_opened_again_once() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.set("a", b"one").unwrap();
    // The service goes away mid-call once: the call is made again on a
    // new connection, with a new session.
    fake.state().drops = 1;
    assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"one"[..]));
    assert_eq!(fake.state().connections, 2);
    assert_eq!(fake.state().sessions, 2);
    // Twice in a row: the call is refused, not made a third time.
    fake.state().drops = 2;
    let refused = vault.get("a").unwrap_err();
    assert!(refused.contains("went away"), "{refused}");
    assert_eq!(fake.state().connections, 3);
    assert_eq!(fake.state().drops, 0);
    // And the next call starts over.
    assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"one"[..]));
    assert_eq!(fake.state().connections, 4);
}

#[test]
fn an_oversized_answer_is_refused_and_the_connection_left() {
    let fake = Fake::start();
    let vault = open(&fake);
    vault.set("a", b"one").unwrap();
    fake.state().oversize = true;
    let refused = vault.get("a").unwrap_err();
    assert!(refused.contains("over the limit"), "{refused}");
    // Not asked again on its own; the next call is on a new connection.
    assert_eq!(fake.called("SearchItems"), 1);
    assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"one"[..]));
    assert_eq!(fake.state().connections, 2);
}

#[test]
fn an_oversized_secret_is_refused_before_anything_is_sent() {
    let fake = Fake::start();
    let vault = open(&fake);
    let refused = vault.set("a", &vec![7u8; 2 << 20]).unwrap_err();
    assert!(refused.contains("over the limit"), "{refused}");
    assert_eq!(fake.called("CreateItem"), 0);
    vault.set("a", b"one").unwrap();
    assert_eq!(fake.state().connections, 1);
}

#[test]
fn with_no_default_alias_the_default_collection_path_is_used() {
    let fake = Fake::start();
    let vault = open(&fake);
    fake.state().no_alias = true;
    vault.set("a", b"one").unwrap();
    assert_eq!(fake.state().created_on, [fake::DEFAULT_ALIAS]);
    assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"one"[..]));
}

#[test]
fn calls_from_several_threads_take_turns() {
    let fake = Fake::start();
    let vault = std::sync::Arc::new(open(&fake));
    let threads: Vec<_> = (0..4)
        .map(|n| {
            let vault = std::sync::Arc::clone(&vault);
            std::thread::spawn(move || {
                let name = format!("name-{n}");
                for round in 0..10u8 {
                    vault.set(&name, &[n, round]).unwrap();
                    assert_eq!(vault.get(&name).unwrap().unwrap(), [n, round]);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(fake.state().items.len(), 4);
    assert_eq!(fake.state().connections, 1);
}

#[test]
fn nothing_listening_and_an_unusable_address_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let nowhere = format!("unix:path={}", dir.path().join("none").display());
    let refused = SecretService::open(&nowhere).unwrap_err();
    assert!(refused.contains("nothing answers at the bus"), "{refused}");
    assert!(SecretService::open("tcp:host=localhost,port=1").is_err());
    // A service that refuses to open a session.
    let fake = Fake::start();
    fake.state().fail = Some(("OpenSession", "org.example.Error.No"));
    let refused = SecretService::open(&fake.address()).unwrap_err();
    assert!(refused.contains("org.example.Error.No"), "{refused}");
}

#[cfg(target_os = "linux")]
#[test]
fn an_abstract_socket_address_is_connected_to() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener};

    // Named for this process, in the abstract namespace: no file is made.
    let name = format!("com.isonomic.vault-test-{}", std::process::id());
    let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
    let listener = UnixListener::bind_addr(&addr).unwrap();
    let address = vault::dbus::address::parse(&format!("unix:abstract={name}")).unwrap();
    address[0].connect().unwrap();
    listener.accept().unwrap();
}

#[cfg(target_os = "linux")]
mod engine {
    use super::fake::Fake;

    #[test]
    fn a_scratch_capsule_keeps_its_secrets_in_memory_and_says_nothing() {
        let fake = Fake::start();
        let (vault, note) = vault::choose(true, Some(&fake.address()));
        assert_eq!(note, None);
        vault.set("a", b"one").unwrap();
        assert!(fake.state().items.is_empty());
        assert_eq!(fake.state().connections, 0);
    }

    #[test]
    fn the_engine_keeps_its_secrets_in_the_secret_service_that_answers() {
        let fake = Fake::start();
        let (vault, note) = vault::choose(false, Some(&fake.address()));
        assert_eq!(note, None);
        vault.set("a", b"one").unwrap();
        assert_eq!(fake.state().items.len(), 1);
        // A second engine start reads what the first kept.
        let (again, _) = vault::choose(false, Some(&fake.address()));
        assert_eq!(again.get("a").unwrap().as_deref(), Some(&b"one"[..]));
    }

    #[test]
    fn with_no_bus_address_the_engine_keeps_them_in_memory_and_says_why() {
        for missing in [None, Some(""), Some("  ")] {
            let (vault, note) = vault::choose(false, missing);
            assert_eq!(
                note.as_deref(),
                Some(
                    "secrets are kept in memory for this run only: \
                     no session bus (DBUS_SESSION_BUS_ADDRESS is not set)"
                )
            );
            vault.set("a", b"one").unwrap();
            assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"one"[..]));
        }
    }

    #[test]
    fn with_nothing_listening_the_engine_keeps_them_in_memory_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let nowhere = format!("unix:path={}", dir.path().join("none").display());
        let (vault, note) = vault::choose(false, Some(&nowhere));
        let note = note.unwrap();
        assert!(
            note.starts_with(
                "secrets are kept in memory for this run only: \
                 the desktop's secret service did not answer (nothing answers at the bus"
            ),
            "{note}"
        );
        vault.set("a", b"one").unwrap();
        assert_eq!(vault.get("a").unwrap().as_deref(), Some(&b"one"[..]));
    }

    #[test]
    fn a_bus_with_no_secret_service_falls_back_to_memory_too() {
        let fake = Fake::start();
        fake.state().fail = Some(("OpenSession", "org.freedesktop.DBus.Error.ServiceUnknown"));
        let (vault, note) = vault::choose(false, Some(&fake.address()));
        let note = note.unwrap();
        assert!(note.contains("ServiceUnknown"), "{note}");
        vault.set("a", b"one").unwrap();
        assert!(fake.state().items.is_empty());
    }
}

/// Waits short enough that a test of a service that hangs ends soon, and
/// long enough that a stand-in that answers is never taken for one that
/// hangs; a quiet that never runs out during the test.
fn short() -> Waits {
    Waits {
        open: std::time::Duration::from_secs(1),
        call: std::time::Duration::from_secs(1),
        quiet: std::time::Duration::from_secs(3600),
    }
}

#[test]
fn a_service_that_hangs_at_the_start_is_given_up_on() {
    let fake = Fake::start();
    fake.state().hang = Some("OpenSession");
    let refused = SecretService::open_with(&fake.address(), short()).unwrap_err();
    assert!(refused.contains("did not answer in time"), "{refused}");
}

#[test]
fn once_a_call_gets_no_answer_the_next_ones_fail_at_once() {
    let fake = Fake::start();
    let service = SecretService::open_with(&fake.address(), short()).unwrap();
    service.set("connection-token/a", b"one").unwrap();
    fake.state().hang = Some("SearchItems");

    let first = service.get("connection-token/a").unwrap_err();
    assert!(first.contains("did not answer in time"), "{first}");
    let connections = fake.state().connections;
    let searches = fake.called("SearchItems");
    // Left alone: no new connection, nothing sent.
    for _ in 0..3 {
        assert_eq!(
            service.get("connection-token/a").unwrap_err(),
            NOT_ANSWERING
        );
    }
    assert_eq!(
        service.delete("connection-token/a").unwrap_err(),
        NOT_ANSWERING
    );
    let after = fake.state().connections;
    assert_eq!(after, connections);
    assert_eq!(fake.called("SearchItems"), searches);
}

#[test]
fn after_the_quiet_the_service_is_tried_again() {
    let fake = Fake::start();
    let waits = Waits {
        quiet: std::time::Duration::ZERO,
        ..short()
    };
    let service = SecretService::open_with(&fake.address(), waits).unwrap();
    service.set("connection-token/a", b"one").unwrap();
    fake.state().hang = Some("SearchItems");
    assert!(service.get("connection-token/a").is_err());
    fake.state().hang = None;
    assert_eq!(
        service.get("connection-token/a").unwrap(),
        Some(b"one".to_vec())
    );
}

#[test]
fn a_call_behind_a_slow_one_has_its_own_time() {
    let fake = Fake::start();
    let waits = Waits {
        call: std::time::Duration::from_secs(3),
        ..short()
    };
    let service = SecretService::open_with(&fake.address(), waits).unwrap();
    service.set("connection-token/a", b"one").unwrap();
    // Two of these one after the other take longer than one may.
    fake.state().slow = Some(("SearchItems", std::time::Duration::from_millis(1700)));
    std::thread::scope(|scope| {
        let gets: Vec<_> = (0..2)
            .map(|_| scope.spawn(|| service.get("connection-token/a")))
            .collect();
        for get in gets {
            assert_eq!(get.join().unwrap(), Ok(Some(b"one".to_vec())));
        }
    });
    // And the service is not left alone after it.
    fake.state().slow = None;
    assert!(service.get("connection-token/a").is_ok());
}
