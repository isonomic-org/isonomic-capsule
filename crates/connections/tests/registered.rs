// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sign-ins with an app registered ahead of time, and with a client id
//! metadata document, against the fake tool server and its fake sign-in
//! server on loopback: each redirect style, a registered client used only
//! at its own sign-in server and host, a client that cannot be used saying
//! why, and no secret in any `Debug` print, error or event; and a sign-in
//! server whose description names another issuer refused. Hermetic: no
//! network.

mod fake;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use connections::catalogue::Catalogue;
use connections::clients::Clients;
use connections::{Connection, Connections, NewConnection, Options, Server, SignInListener, State};
use vault::MemoryVault;

const CLIENT_ID: &str = "notes-desktop.apps.notes.example";
const SECRET: &str = "installed-app-s3cret";
const DOCUMENT: &str = "https://isonomic.example/oauth/client.json";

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

/// One entry, `notes`, at `https://notes.example/tools` with `auth`, and
/// one registered client, `notes-desktop`, with `fields`, all moved to the
/// fake.
fn catalogue(fake: &fake::Fake, auth: &str, fields: &str) -> Catalogue {
    let clients = format!(
        r#"{{"version": 1, "clients": [{{"name": "notes-desktop", "vendor": "Notes Inc",
            "client_id": "{CLIENT_ID}", "issuer": "https://notes.example/auth",
            "scopes": ["notes.read"], "notes": "Shows the app's name and icon.", {fields}}}]}}"#
    );
    let given = |name: &str| (name == "notes-desktop").then(|| SECRET.to_string());
    let clients = Clients::parse(&clients, &given).unwrap();
    let entries = format!(
        r#"{{"version": 1, "entries": [{{"key": "notes", "name": "Notes", "vendor": "Notes Inc",
            "server": {{"url": "https://notes.example/tools"}}, "transport": "http",
            "auth": {auth}}}]}}"#
    );
    Catalogue::parse_with(&[("test.json", &entries)], clients)
        .unwrap()
        .rebased(&format!("http://127.0.0.1:{}", fake.port))
        .unwrap()
}

const REGISTERED: &str = r#"{"kind": "registered", "client": "notes-desktop"}"#;

fn open(options: Options) -> (tempfile::TempDir, Arc<Connections>) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(MemoryVault::default());
    let list = Connections::open(dir.path(), vault, options).unwrap();
    (dir, list)
}

fn with(catalogue: Catalogue) -> Options {
    Options {
        catalogue,
        ..Options::default()
    }
}

fn notes(url: String) -> NewConnection {
    NewConnection {
        name: "Notes".into(),
        key: Some("notes".into()),
        server: Server::Remote { url },
        token: None,
    }
}

/// Start the sign-in: the page's query, with the fake told the challenge.
async fn start(list: &Arc<Connections>, id: &str, fake: &fake::Fake) -> HashMap<String, String> {
    let page = list.sign_in(id).await.unwrap();
    let page = reqwest::Url::parse(&page).unwrap();
    let query: HashMap<_, _> = page.query_pairs().into_owned().collect();
    fake.state().challenge = Some(query["code_challenge"].clone());
    query
}

/// The person's browser coming back with `code`.
async fn back(query: &HashMap<String, String>, code: &str) -> String {
    let url = format!(
        "{}?code={code}&state={}",
        query["redirect_uri"], query["state"]
    );
    reqwest::get(&url).await.unwrap().text().await.unwrap()
}

/// Every change seen so far on `events`.
fn drain(events: &mut tokio::sync::broadcast::Receiver<Connection>) -> Vec<Connection> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_client_signs_in_at_any_port_with_its_installed_app_secret() {
    let server = fake::start().await;
    server.state().accepted.push("tok-1".into());
    let fields = r#""redirect": "loopback-any-port", "secret": "installed-app""#;
    server.state().clients = vec![(CLIENT_ID.into(), Some(SECRET.into()))];
    let options = with(catalogue(&server, REGISTERED, fields));
    assert!(!format!("{options:?}").contains(SECRET));
    let (_dir, list) = open(options);
    let mut events = list.subscribe();
    let added = list.add(notes(server.url())).unwrap();
    until(&list, &added.id, State::NeedsSignIn).await;

    // A code the sign-in server turns down: the error says nothing secret.
    let query = start(&list, &added.id, &server).await;
    assert_eq!(query["client_id"], CLIENT_ID);
    assert_eq!(query["scope"], "notes.read", "the client's scopes");
    assert!(query["redirect_uri"].starts_with("http://127.0.0.1:"));
    assert!(!query.values().any(|v| v.contains(SECRET)));
    back(&query, "not-the-code").await;
    until(&list, &added.id, State::Failed).await;
    let failed = list.get(&added.id).unwrap();
    assert!(!format!("{failed:?}").contains(SECRET));

    let query = start(&list, &added.id, &server).await;
    assert!(back(&query, "code-1").await.contains("signed in"));
    until(&list, &added.id, State::Ready).await;
    assert_eq!(server.state().registrations, 0, "no registration");
    let forms = server.state().token_forms.clone();
    let last = forms.last().unwrap();
    assert_eq!(last["client_id"], CLIENT_ID);
    assert_eq!(last["client_secret"], SECRET);
    for event in drain(&mut events) {
        assert!(!format!("{event:?}").contains(SECRET), "{event:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_client_with_a_fixed_port_comes_back_there() {
    let server = fake::start().await;
    server.state().accepted.push("tok-1".into());
    server.state().clients = vec![(CLIENT_ID.into(), None)];
    let fields = r#""redirect": "loopback-fixed""#;

    // No port in the engine's configuration: refused, saying so.
    let (_dir, unset) = open(with(catalogue(&server, REGISTERED, fields)));
    let added = unset.add(notes(server.url())).unwrap();
    until(&unset, &added.id, State::NeedsSignIn).await;
    let error = unset.sign_in(&added.id).await.unwrap_err();
    assert!(error.contains("fixed port"), "{error}");

    // The engine's port, already in use: the page cannot start.
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let options = Options {
        sign_in_port: Some(held.local_addr().unwrap().port()),
        ..with(catalogue(&server, REGISTERED, fields))
    };
    let (_dir, taken) = open(options);
    let added = taken.add(notes(server.url())).unwrap();
    until(&taken, &added.id, State::NeedsSignIn).await;
    let error = taken.sign_in(&added.id).await.unwrap_err();
    assert!(error.contains("could not start"), "{error}");

    // A listener bound ahead and handed to the engine: its port is the
    // page's, with no port freed and bound again.
    let handed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = handed.local_addr().unwrap().port();
    let options = Options {
        sign_in_listener: Some(SignInListener::new(handed)),
        ..with(catalogue(&server, REGISTERED, fields))
    };
    let (_dir, list) = open(options);
    let added = list.add(notes(server.url())).unwrap();
    let second = list.add(notes(server.url())).unwrap();
    until(&list, &added.id, State::NeedsSignIn).await;
    until(&list, &second.id, State::NeedsSignIn).await;
    let query = start(&list, &added.id, &server).await;
    assert_eq!(
        query["redirect_uri"],
        format!("http://127.0.0.1:{port}/callback")
    );
    assert_eq!(query["client_id"], CLIENT_ID);
    // One sign-in at a time on the page.
    let busy = list.sign_in(&second.id).await.unwrap_err();
    assert!(busy.contains("Another sign-in"), "{busy}");
    assert!(back(&query, "code-1").await.contains("signed in"));
    until(&list, &added.id, State::Ready).await;
    let forms = server.state().token_forms.clone();
    assert!(!forms.last().unwrap().contains_key("client_secret"));
    // Once it is done, the next one gets the page.
    let query = start(&list, &second.id, &server).await;
    assert_eq!(
        query["redirect_uri"],
        format!("http://127.0.0.1:{port}/callback")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_server_whose_description_names_another_is_refused() {
    let server = fake::start().await;
    server.state().issuer = Some("https://elsewhere.example/auth".into());
    let (_dir, list) = open(with(Catalogue::empty()));
    let added = list.add(notes(server.url())).unwrap();
    until(&list, &added.id, State::NeedsSignIn).await;
    let error = list.sign_in(&added.id).await.unwrap_err();
    assert!(error.contains("names another server"), "{error}");
    assert_eq!(server.state().registrations, 0, "nothing sent to it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_client_is_used_only_at_its_own_sign_in_server_and_host() {
    let known = fake::start().await;
    let other = fake::start().await;
    let fields = r#""redirect": "loopback-any-port""#;
    let (_dir, list) = open(with(catalogue(&known, REGISTERED, fields)));

    // The same key at another host: a custom connection, which registers
    // itself there; the registered client id never goes to it.
    let elsewhere = list.add(notes(other.url())).unwrap();
    until(&list, &elsewhere.id, State::NeedsSignIn).await;
    let query = start(&list, &elsewhere.id, &other).await;
    assert_eq!(query["client_id"], "client-1");
    assert_eq!(other.state().registrations, 1);

    // The entry's own server naming another sign-in server: refused before
    // the browser is sent anywhere.
    known.state().auth_server = Some(format!("http://127.0.0.1:{}/auth", other.port));
    let added = list.add(notes(known.url())).unwrap();
    until(&list, &added.id, State::NeedsSignIn).await;
    let error = list.sign_in(&added.id).await.unwrap_err();
    assert!(
        error.contains("not the one its app is registered with"),
        "{error}"
    );
    assert_eq!(other.state().registrations, 1, "no registration there");
    let sent = format!("{:?}", other.state().token_forms);
    assert!(!sent.contains(CLIENT_ID), "{sent}");
    assert_eq!(known.state().registrations, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_cannot_be_used_says_why() {
    let server = fake::start().await;
    for (fields, words) in [
        (
            r#""redirect": "loopback-any-port", "secret": "confidential""#,
            "cannot do yet",
        ),
        (r#""redirect": "https-relay""#, "cannot do yet"),
    ] {
        let (_dir, list) = open(with(catalogue(&server, REGISTERED, fields)));
        // Listed as coming soon, so not added, in the words it is listed with.
        let error = list.add(notes(server.url())).unwrap_err();
        assert!(
            error.starts_with("Notes ") && error.contains(words),
            "{error}"
        );
        assert!(list.list().is_empty());
    }

    // An installed-app client built without its secret.
    let clients = format!(
        r#"{{"version": 1, "clients": [{{"name": "notes-desktop", "vendor": "Notes Inc",
            "client_id": "{CLIENT_ID}", "issuer": "https://notes.example/auth",
            "redirect": "loopback-any-port", "secret": "installed-app"}}]}}"#
    );
    let clients = Clients::parse(&clients, &|_| None).unwrap();
    let entries = r#"{"version": 1, "entries": [{"key": "notes", "name": "Notes",
        "vendor": "Notes Inc", "server": {"url": "https://notes.example/tools"},
        "transport": "http", "auth": {"kind": "registered", "client": "notes-desktop"}}]}"#;
    let catalogue = Catalogue::parse_with(&[("test.json", entries)], clients)
        .unwrap()
        .rebased(&format!("http://127.0.0.1:{}", server.port))
        .unwrap();
    let (_dir, list) = open(with(catalogue));
    let error = list.add(notes(server.url())).unwrap_err();
    assert!(error.contains("built without the app secret"), "{error}");
    // The same key at another address is a custom connection, and is added.
    assert!(list
        .add(notes("https://elsewhere.example/tools".into()))
        .is_ok());
    assert!(server.state().token_forms.is_empty());
    assert_eq!(server.state().registrations, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_entry_not_checked_or_needing_an_app_is_not_added() {
    let server = fake::start().await;
    let entry = |auth: &str| {
        format!(
            r#"{{"key": "notes", "name": "Notes", "vendor": "Notes Inc",
            "server": {{"url": "https://notes.example/tools"}}, "transport": "http",
            "auth": {auth}}}"#
        )
    };
    for (file, words) in [
        (
            format!(
                r#"{{"version": 1, "checked": false, "entries": [{}]}}"#,
                entry(r#"{"kind": "open"}"#)
            ),
            "not checked with its server yet",
        ),
        (
            format!(
                r#"{{"version": 1, "entries": [{}]}}"#,
                entry(r#"{"kind": "app_needed", "register_at": "https://notes.example/apps"}"#)
            ),
            "needs an app registered with Notes Inc",
        ),
    ] {
        let catalogue = Catalogue::parse(&[("test.json", &file)])
            .unwrap()
            .rebased(&format!("http://127.0.0.1:{}", server.port))
            .unwrap();
        let (_dir, list) = open(with(catalogue));
        let error = list.add(notes(server.url())).unwrap_err();
        assert!(error.contains(words), "{error}");
        assert!(list.list().is_empty());
    }
    assert_eq!(server.state().registrations, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_metadata_document_is_the_client_id_when_the_server_takes_them() {
    let server = fake::start().await;
    server.state().accepted.push("tok-1".into());
    server.state().metadata_documents = true;
    server.state().clients = vec![(DOCUMENT.into(), None)];
    let auth = format!(r#"{{"kind": "metadata_document", "url": "{DOCUMENT}"}}"#);
    let fields = r#""redirect": "loopback-any-port""#;
    let (_dir, list) = open(with(catalogue(&server, &auth, fields)));
    let added = list.add(notes(server.url())).unwrap();
    until(&list, &added.id, State::NeedsSignIn).await;
    let query = start(&list, &added.id, &server).await;
    assert_eq!(query["client_id"], DOCUMENT);
    assert!(back(&query, "code-1").await.contains("signed in"));
    until(&list, &added.id, State::Ready).await;
    assert_eq!(server.state().registrations, 0);

    // A server that does not take them: the engine registers, as before.
    server.state().metadata_documents = false;
    let again = list.add(notes(server.url())).unwrap();
    until(&list, &again.id, State::NeedsSignIn).await;
    let query = start(&list, &again.id, &server).await;
    assert_eq!(query["client_id"], "client-1");
    assert_eq!(server.state().registrations, 1);
}
