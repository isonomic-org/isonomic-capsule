// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The device network settings: off by default, only addresses this engine
//! would act on, written before they are published; and the network socket
//! closed unless something needs it.

use devices::{Settings, SettingsError, SettingsStore, SocketNeed, MAX_RENDEZVOUS};
use registry::Store;
use test_support::bound::within;

fn with(rendezvous: &[&str]) -> Settings {
    Settings {
        connections: true,
        rendezvous: rendezvous.iter().map(|s| s.to_string()).collect(),
        stay_awake: false,
    }
}

#[test]
fn accepted_server_addresses() {
    for ok in [
        "https://relay.example.org",
        "https://relay.example.org/",
        "https://relay.example.org:8443",
        "https://10.0.0.2:443",
        "https://[fd00::2]",
        "https://[fd00::2]:8443/",
    ] {
        assert!(with(&[ok]).check().is_ok(), "{ok}");
    }
}

#[test]
fn refused_server_addresses() {
    for bad in [
        "",
        "relay.example.org",
        "http://relay.example.org",
        "https://",
        "https://Relay.example.org",
        "https://relay..example.org",
        "https://-relay.example.org",
        "https://user@relay.example.org",
        "https://relay.example.org/path",
        "https://relay.example.org?x=1",
        "https://relay.example.org:0",
        "https://relay.example.org:+80",
        "https://relay.example.org:70000",
        "https://relay.example.org:",
        "https://[fd00::2",
        "https://[]",
        "https://[fd00::2]x",
        "https://relay.example.org\n",
    ] {
        assert!(
            matches!(with(&[bad]).check(), Err(SettingsError::Address(_))),
            "{bad:?}"
        );
    }
    let long = format!("https://{}.org", "a.".repeat(140));
    assert!(with(&[&long]).check().is_err());
}

#[test]
fn at_most_four_servers_each_once() {
    let four: Vec<String> = (0..MAX_RENDEZVOUS)
        .map(|i| format!("https://r{i}.example.org"))
        .collect();
    let refs: Vec<&str> = four.iter().map(String::as_str).collect();
    assert!(with(&refs).check().is_ok());
    let mut five = refs.clone();
    five.push("https://r9.example.org");
    assert!(matches!(with(&five).check(), Err(SettingsError::TooMany)));
    assert!(matches!(
        with(&["https://a.example.org", "https://a.example.org"]).check(),
        Err(SettingsError::Twice(_))
    ));
}

#[tokio::test]
async fn connections_are_off_by_default_and_settings_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let settings = Settings {
        connections: true,
        rendezvous: vec![
            "https://a.example.org".into(),
            "https://b.example.org".into(),
        ],
        stay_awake: true,
    };
    {
        let store = SettingsStore::new(Store::open(&path).unwrap());
        assert_eq!(store.get().await.unwrap(), Settings::default());
        assert!(!Settings::default().connections);
        store.set(&settings).await.unwrap();
    }
    let store = SettingsStore::new(Store::open(&path).unwrap());
    assert_eq!(store.get().await.unwrap(), settings);

    // Turned off again, with no servers: the local network only.
    store.set(&Settings::default()).await.unwrap();
    assert_eq!(store.get().await.unwrap(), Settings::default());
}

#[tokio::test]
async fn refused_settings_change_nothing_and_saved_ones_are_published_after_the_write() {
    let registry = Store::in_memory().unwrap();
    let store = SettingsStore::new(registry.clone());
    let mut changes = store.changes();
    assert!(store.set(&with(&["http://a.example.org"])).await.is_err());
    assert_eq!(store.get().await.unwrap(), Settings::default());
    assert!(changes.try_recv().is_err());

    let good = with(&["https://a.example.org"]);
    store.set(&good).await.unwrap();
    assert_eq!(within("the notice", changes.recv()).await.unwrap(), good);
    let other = SettingsStore::new(registry);
    assert_eq!(other.get().await.unwrap(), good);
}

#[test]
fn the_network_socket_is_open_only_while_something_needs_it() {
    assert!(!SocketNeed::default().open());
    assert!(!SocketNeed::from_settings(&Settings::default()).open());
    assert!(SocketNeed::from_settings(&with(&[])).open());
    for need in [
        SocketNeed {
            pairing: true,
            ..SocketNeed::default()
        },
        SocketNeed {
            controlling: true,
            ..SocketNeed::default()
        },
    ] {
        assert!(need.open());
    }
}
