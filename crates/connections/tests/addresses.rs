// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The addresses a sign-in uses when a server names them: plain http, the
//! local network, link-local and unique-local addresses, and a name or
//! password in an address are refused with a plain message before
//! anything is sent there, while a server on this computer still signs in
//! at its own sign-in server on this computer. Against the fake tool
//! server and its sign-in server on loopback. Hermetic: no network.

mod fake;

use std::sync::Arc;
use std::time::Duration;

use connections::catalogue::Catalogue;
use connections::{Connections, NewConnection, Options, Server, State};
use serde_json::json;
use vault::MemoryVault;

async fn until(connections: &Connections, id: &str, state: State) {
    let mut changes = connections.subscribe();
    let wait = async {
        loop {
            if connections.get(id).map(|c| c.state) == Some(state) {
                return;
            }
            if let Err(tokio::sync::broadcast::error::RecvError::Closed) = changes.recv().await {
                panic!("the list stopped sending changes");
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("{id} never became {state:?}: {:?}", connections.get(id)));
}

/// Start a sign-in to `server`, as set up: its error, or `None`.
async fn sign_in(server: &fake::Fake) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    let options = Options {
        catalogue: Catalogue::empty(),
        ..Options::default()
    };
    let list = Connections::open(dir.path(), Arc::new(MemoryVault::default()), options).unwrap();
    let added = list
        .add(NewConnection {
            name: "Notes".into(),
            key: None,
            server: Server::Remote { url: server.url() },
            token: None,
        })
        .unwrap();
    until(&list, &added.id, State::NeedsSignIn).await;
    list.sign_in(&added.id).await.err()
}

fn refused(error: Option<String>, what: &str) {
    let error = error.unwrap_or_else(|| panic!("{what}: the sign-in started"));
    assert!(
        error.starts_with("The sign-in could not start: its server named an address"),
        "{what}: {error}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_server_named_at_a_refused_address_is_not_asked() {
    let server = fake::start().await;
    let port = server.port;
    for (address, what) in [
        ("http://auth.example.com/auth".to_string(), "plain http"),
        ("https://10.0.0.1/auth".into(), "a private address"),
        ("https://192.168.1.20/auth".into(), "a private address"),
        ("https://169.254.169.254/latest".into(), "link-local"),
        ("https://[fe80::1]/auth".into(), "link-local"),
        ("https://[fd00::1]/auth".into(), "unique-local"),
        ("https://0.0.0.0/auth".into(), "no address"),
        (format!("http://u:p@127.0.0.1:{port}/auth"), "a password"),
    ] {
        server.state().auth_server = Some(address);
        refused(sign_in(&server).await, what);
    }
    assert_eq!(server.state().registrations, 0, "nothing sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn endpoints_at_refused_addresses_are_not_used() {
    let server = fake::start().await;
    for (field, address) in [
        ("token_endpoint", "https://192.168.0.10/token"),
        ("token_endpoint", "http://auth.example.com/token"),
        (
            "registration_endpoint",
            "https://[::ffff:10.0.0.1]/register",
        ),
        (
            "registration_endpoint",
            "https://u@auth.example.com/register",
        ),
        ("authorization_endpoint", "https://172.16.0.1/authorize"),
        ("authorization_endpoint", "javascript:alert(1)"),
    ] {
        server.state().described = vec![(field.into(), json!(address))];
        refused(sign_in(&server).await, &format!("{field} {address}"));
    }
    assert_eq!(server.state().registrations, 0, "nothing sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_on_this_computer_signs_in_on_this_computer() {
    let server = fake::start().await;
    let port = server.port;
    // Its own sign-in server, named by loopback address or by name.
    for auth in [
        format!("http://127.0.0.1:{port}/auth"),
        format!("http://localhost:{port}/auth"),
    ] {
        server.state().auth_server = Some(auth.clone());
        server.state().issuer = Some(auth);
        assert_eq!(sign_in(&server).await, None);
    }
    assert_eq!(server.state().registrations, 2);
}
