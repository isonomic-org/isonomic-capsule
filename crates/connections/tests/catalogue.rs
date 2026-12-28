// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Catalogue entries against the fake tool server on loopback: an entry,
//! re-based to the fake's address, decides how a connection with its key
//! is signed in to there, and nowhere else. Hermetic: no network.

mod fake;

use std::sync::Arc;
use std::time::Duration;

use connections::catalogue::Catalogue;
use connections::{Connections, NewConnection, Options, Server, State};
use vault::MemoryVault;

async fn until(connections: &Connections, id: &str, state: State) {
    // Woken by the list's own changes; the timeout only bounds a failing
    // test.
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

/// One entry, `notes`, at `https://notes.example/tools`, moved to the fake.
fn catalogue(fake: &fake::Fake, auth: &str, extra: &str) -> Catalogue {
    let text = format!(
        r#"{{"version": 1, "entries": [{{"key": "notes", "name": "Notes", "vendor": "Notes Inc",
            "server": {{"url": "https://notes.example/tools"}}, "transport": "http",
            "auth": {auth} {extra}}}]}}"#
    );
    Catalogue::parse(&[("test.json", &text)])
        .unwrap()
        .rebased(&format!("http://127.0.0.1:{}", fake.port))
        .unwrap()
}

const TOKEN: &str =
    r#"{"kind": "token", "header": "x-api-key", "how_to_get": "Make a key under Settings."}"#;

fn open(catalogue: Catalogue) -> (tempfile::TempDir, Arc<Connections>) {
    let dir = tempfile::tempdir().unwrap();
    let options = Options {
        catalogue,
        ..Options::default()
    };
    let vault = Arc::new(MemoryVault::default());
    let list = Connections::open(dir.path(), vault, options).unwrap();
    (dir, list)
}

fn notes(url: String, token: Option<&str>) -> NewConnection {
    NewConnection {
        name: "Notes".into(),
        key: Some("notes".into()),
        server: Server::Remote { url },
        token: token.map(str::to_string),
    }
}

fn marks(list: &Connections, id: &str) -> Vec<(String, bool)> {
    let tools = list.tools(id).unwrap();
    tools.into_iter().map(|t| (t.name, t.read_only)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_entry_sends_the_token_in_its_header_and_marks_acting_tools() {
    let server = fake::start().await;
    server.state().key_header = Some("x-api-key".into());
    server.state().accepted.push("key-1".into());
    let (_dir, list) = open(catalogue(&server, TOKEN, r#", "acts": ["search"]"#));

    let added = list.add(notes(server.url(), Some("key-1"))).unwrap();
    until(&list, &added.id, State::Ready).await;
    // The server says `search` only reads; the entry says it acts.
    let want = [("search".to_string(), false), ("delete".to_string(), false)];
    assert_eq!(marks(&list, &added.id), want);
    let error = list.sign_in(&added.id).await.unwrap_err();
    assert!(error.contains("Make a key under Settings."), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_entry_is_never_applied_to_another_host() {
    let known = fake::start().await;
    let other = fake::start().await;
    other.state().accepted.push("key-1".into());
    let (_dir, list) = open(catalogue(&known, TOKEN, r#", "acts": ["search"]"#));

    // The same key at another address: a custom connection, its token
    // sent as a bearer and the server's read-only word kept.
    let added = list.add(notes(other.url(), Some("key-1"))).unwrap();
    until(&list, &added.id, State::Ready).await;
    let want = [("search".to_string(), true), ("delete".to_string(), false)];
    assert_eq!(marks(&list, &added.id), want);

    // Signed in to in the browser like any custom server, too.
    let bare = list.add(notes(other.url(), None)).unwrap();
    until(&list, &bare.id, State::NeedsSignIn).await;
    assert!(list.sign_in(&bare.id).await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_register_entry_asks_for_its_own_scopes() {
    let server = fake::start().await;
    let (_dir, list) = open(catalogue(
        &server,
        r#"{"kind": "register"}"#,
        r#", "scopes": ["notes.read", "notes.write"]"#,
    ));
    let added = list.add(notes(server.url(), None)).unwrap();
    until(&list, &added.id, State::NeedsSignIn).await;
    let page = reqwest::Url::parse(&list.sign_in(&added.id).await.unwrap()).unwrap();
    let scope = page.query_pairs().find(|(k, _)| k == "scope").unwrap().1;
    assert_eq!(scope, "notes.read notes.write");

    // Without the key the server's own list is asked for.
    let mut custom = notes(server.url(), None);
    custom.key = None;
    let custom = list.add(custom).unwrap();
    until(&list, &custom.id, State::NeedsSignIn).await;
    let page = reqwest::Url::parse(&list.sign_in(&custom.id).await.unwrap()).unwrap();
    let scope = page.query_pairs().find(|(k, _)| k == "scope").unwrap().1;
    assert_eq!(scope, "notes");
}

#[test]
fn the_engine_knows_the_built_in_entries_by_default() {
    use connections::catalogue::Address;
    let options = Options::default();
    // The first built-in entry with one address, whichever it is.
    let (key, url) = (options.catalogue.entries().iter())
        .find_map(|e| match &e.server {
            Address::Url(url) => Some((e.key.clone(), url.clone())),
            _ => None,
        })
        .expect("a built-in entry");
    assert!(options.catalogue.get(&key).is_some());
    let at = |url: &str| Server::Remote { url: url.into() };
    let found = |url: &str| options.catalogue.lookup(Some(&key), &at(url)).is_some();
    assert!(found(&url));
    let host = reqwest::Url::parse(&url)
        .unwrap()
        .host_str()
        .unwrap()
        .to_string();
    assert!(!found(&url.replacen(&host, &format!("{host}.example"), 1)));
}

/// The engine vouches only for a connection signed in to as a checked
/// entry: the same key at another address, a connection with no key, or
/// an entry whose server is not checked yet is not reviewed.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_checked_entry_at_its_own_address_is_reviewed() {
    let known = fake::start().await;
    let other = fake::start().await;
    let (_dir, list) = open(catalogue(&known, TOKEN, ""));
    let entry = list.add(notes(known.url(), Some("key-1"))).unwrap();
    assert!(list.reviewed(&entry));
    let elsewhere = list.add(notes(other.url(), Some("key-1"))).unwrap();
    assert!(!list.reviewed(&elsewhere));
    let mut custom = notes(known.url(), Some("key-1"));
    custom.key = None;
    assert!(!list.reviewed(&list.add(custom).unwrap()));

    // One kept from before its file was marked unchecked.
    let text = format!(
        r#"{{"version": 1, "checked": false, "entries": [{{"key": "notes", "name": "Notes",
            "vendor": "Notes Inc", "server": {{"url": "https://notes.example/tools"}},
            "transport": "http", "auth": {TOKEN}}}]}}"#
    );
    let unchecked = Catalogue::parse(&[("test.json", &text)])
        .unwrap()
        .rebased(&format!("http://127.0.0.1:{}", known.port))
        .unwrap();
    let (_dir, list) = open(unchecked);
    assert!(!list.reviewed(&entry));
}
