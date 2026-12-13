// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A signed-in connection's tokens on the engine's clock, a manual one
//! here: a token is refreshed shortly before it ends, not only after a
//! refusal; a rotated refresh token is in the vault before the new access
//! token is sent; a refreshed grant that cannot be kept is not used; a
//! refresh ahead that keeps failing is not tried before every request; a
//! refresh that finishes after its connection is removed keeps nothing;
//! and a new connection's id is read on the clock.
//! Against the fake tool server and its sign-in server on loopback.
//! Hermetic: no network, no real timers.

mod fake;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capsule_core::clock::ManualClock;
use connections::catalogue::Catalogue;
use connections::{Connections, NewConnection, Options, Server, State};
use serde_json::json;
use vault::{MemoryVault, Vault};

const START: i64 = 1_800_000_000;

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

/// A memory vault that writes `kept <refresh token>` to the fake's log on
/// each sign-in it keeps, and refuses to keep one when told to.
struct Watched {
    inner: MemoryVault,
    log: Arc<Mutex<fake::State>>,
    refuse: AtomicBool,
}

impl Vault for Watched {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.inner.get(name)
    }

    fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
        if name.ends_with(":sign-in") {
            if self.refuse.load(Ordering::SeqCst) {
                return Err("the key store is locked".into());
            }
            let grant: serde_json::Value = serde_json::from_slice(value).unwrap();
            let line = format!("kept {}", grant["refresh_token"].as_str().unwrap_or("none"));
            self.log.lock().unwrap().log.push(line);
        }
        self.inner.set(name, value)
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        self.inner.delete(name)
    }
}

struct Signed {
    server: fake::Fake,
    clock: Arc<ManualClock>,
    vault: Arc<Watched>,
    list: Arc<Connections>,
    id: String,
    _dir: tempfile::TempDir,
}

/// A custom connection to the fake, signed in at `START` on a manual clock.
async fn signed_in(rotate: bool) -> Signed {
    let server = fake::start().await;
    server.state().rotate = rotate;
    server.state().accepted = vec!["tok-1".into(), "tok-2".into(), "tok-3".into()];
    let clock = Arc::new(ManualClock::at(START));
    let vault = Arc::new(Watched {
        inner: MemoryVault::default(),
        log: Arc::clone(&server.state),
        refuse: AtomicBool::new(false),
    });
    let options = Options {
        catalogue: Catalogue::empty(),
        clock: clock.clone(),
        ..Options::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let list = Connections::open(dir.path(), vault.clone(), options).unwrap();
    let added = list
        .add(NewConnection {
            name: "Notes".into(),
            key: None,
            server: Server::Remote { url: server.url() },
            token: None,
        })
        .unwrap();
    until(&list, &added.id, State::NeedsSignIn).await;
    let page = reqwest::Url::parse(&list.sign_in(&added.id).await.unwrap()).unwrap();
    let query: HashMap<_, _> = page.query_pairs().into_owned().collect();
    server.state().challenge = Some(query["code_challenge"].clone());
    let back = format!(
        "{}?code=code-1&state={}",
        query["redirect_uri"], query["state"]
    );
    reqwest::get(&back).await.unwrap();
    until(&list, &added.id, State::Ready).await;
    Signed {
        server,
        clock,
        vault,
        list,
        id: added.id,
        _dir: dir,
    }
}

impl Signed {
    fn kept(&self) -> serde_json::Value {
        let bytes = self.vault.get(&format!("{}:sign-in", self.id)).unwrap();
        serde_json::from_slice(&bytes.unwrap()).unwrap()
    }

    async fn search(&self) {
        let out = self.list.call(&self.id, "search", json!({"q": "x"})).await;
        assert_eq!(out.unwrap().text, "found \"x\"");
    }

    fn last_token(&self) -> String {
        self.server.state().tokens_seen.last().unwrap().clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_refreshed_shortly_before_it_ends_on_the_clock() {
    let s = signed_in(false).await;
    // The end is on the engine's clock, not the computer's.
    assert_eq!(s.kept()["expires_at"], json!(START + 3600));

    s.clock.advance(3000);
    s.search().await;
    assert_eq!(s.server.state().refreshed, 0, "ten minutes left");
    assert_eq!(s.last_token(), "tok-1");

    // Under a minute left: refreshed before the call, while the old token
    // is still taken, so not after a refusal.
    s.clock.advance(560);
    s.search().await;
    assert_eq!(s.server.state().refreshed, 1);
    assert_eq!(s.last_token(), "tok-2");
    assert_eq!(s.kept()["access_token"], "tok-2");
    assert_eq!(s.kept()["expires_at"], json!(START + 3560 + 3600));

    // The fresh one is not refreshed again.
    s.search().await;
    assert_eq!(s.server.state().refreshed, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rotated_refresh_token_is_kept_before_the_new_token_is_used() {
    let s = signed_in(true).await;
    assert_eq!(s.kept()["refresh_token"], "ref-1");

    s.clock.advance(3590);
    s.search().await;
    assert_eq!(s.kept()["refresh_token"], "ref-2");
    // The next refresh takes only the rotated token, which was kept.
    s.clock.advance(3590);
    s.search().await;
    assert_eq!(s.server.state().refreshed, 2);
    assert_eq!(s.kept()["refresh_token"], "ref-3");

    let log = s.server.state().log.clone();
    let at = |line: &str| log.iter().position(|l| l == line).expect(line);
    assert!(at("kept ref-2") < at("used tok-2"), "{log:?}");
    assert!(at("kept ref-3") < at("used tok-3"), "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refreshed_token_that_cannot_be_kept_is_not_used() {
    let s = signed_in(true).await;
    s.vault.refuse.store(true, Ordering::SeqCst);
    s.clock.advance(3590);
    s.search().await;
    // Refreshed at the server, but not kept, so not sent: the old token
    // is, and the vault still holds the old grant.
    assert_eq!(s.server.state().refreshed, 1);
    assert_eq!(s.last_token(), "tok-1");
    assert!(!s.server.state().tokens_seen.contains(&"tok-2".to_string()));
    assert_eq!(s.kept()["refresh_token"], "ref-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_ahead_that_fails_waits_before_it_is_tried_again() {
    let s = signed_in(false).await;
    s.vault.refuse.store(true, Ordering::SeqCst);
    s.clock.advance(3590);
    s.search().await;
    assert_eq!(s.server.state().token_forms.len(), 2, "one refresh tried");

    // Not tried again before every request: the current token goes.
    s.search().await;
    s.clock.advance(14);
    s.search().await;
    assert_eq!(s.server.state().token_forms.len(), 2);
    assert_eq!(s.last_token(), "tok-1");

    // Once the wait passes, it is tried again, and kept this time.
    s.vault.refuse.store(false, Ordering::SeqCst);
    s.clock.advance(1);
    s.search().await;
    assert_eq!(s.server.state().token_forms.len(), 3);
    assert_eq!(s.last_token(), "tok-3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_that_finishes_after_a_remove_keeps_nothing() {
    let s = signed_in(true).await;
    let arrived = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    s.server.state().hold_refresh = Some((arrived.clone(), release.clone()));
    s.clock.advance(3590);
    // A call refreshes ahead; the token endpoint holds it.
    let list = Arc::clone(&s.list);
    let id = s.id.clone();
    let call = tokio::spawn(async move { list.call(&id, "search", json!({"q": "x"})).await });
    test_support::bound::within(
        "the refresh to reach the token endpoint",
        arrived.notified(),
    )
    .await;

    s.list.remove(&s.id).await.unwrap();
    assert!(s.vault.get(&format!("{}:sign-in", s.id)).unwrap().is_none());
    // The refresh answers only now, after the connection is gone.
    release.notify_one();
    let _ = test_support::bound::within("the call to be answered", call)
        .await
        .unwrap();
    assert_eq!(s.server.state().refreshed, 1, "the server did refresh");
    assert!(s.vault.get(&format!("{}:sign-in", s.id)).unwrap().is_none());
    let log = s.server.state().log.clone();
    assert!(!log.contains(&"kept ref-2".to_string()), "{log:?}");
    assert!(!s.server.state().tokens_seen.contains(&"tok-2".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_connections_id_is_read_on_the_clock() {
    let clock = Arc::new(ManualClock::at(START));
    let options = Options {
        catalogue: Catalogue::empty(),
        clock: clock.clone(),
        ..Options::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(MemoryVault::default());
    let local = |name: &str| NewConnection {
        name: name.into(),
        key: None,
        server: Server::Local {
            command: "/nonexistent/server".into(),
            args: Vec::new(),
        },
        token: None,
    };
    let list = Connections::open(dir.path(), vault.clone(), options.clone()).unwrap();
    let first = list.add(local("one")).unwrap().id;
    assert_eq!(first, format!("conn-{START:x}-1"));
    drop(list);
    // Opened again at the same time on the clock: never the same id.
    let list = Connections::open(dir.path(), vault, options).unwrap();
    let second = list.add(local("two")).unwrap().id;
    assert_ne!(second, first);
    assert!(second.starts_with(&format!("conn-{START:x}-")), "{second}");
}
