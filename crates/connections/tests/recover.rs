// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A server that goes away: a local one that stops while ready is shown as
//! failed, with no tools, and is started again after a wait; the waits get
//! longer until it answers a call; a remote one that cannot be reached, is
//! down or forgot the session is tried again; a refused token is not; and
//! a removed connection stays removed. The waits are the test's own: each
//! is recorded, and ends when the test says so. Hermetic: no network.

#[allow(dead_code)]
mod fake;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use capsule_core::clock::ManualClock;
use connections::recover::{STEADY, WAITS};
use connections::{Connections, NewConnection, Options, Server, State};
use serde_json::json;
use test_support::bound::within;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::Semaphore;
use vault::MemoryVault;

/// Stops without a word when `stop` is called.
const SERVER: &str = r#"#!/bin/sh
[ -e "$0.broken" ] && exit 1
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"stand-in","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"find"},{"name":"stop"}]}}\n' "$id" ;;
    *'"name":"stop"'*)
      exit 0 ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"found"}]}}\n' "$id" ;;
  esac
done
"#;

struct Setup {
    dir: tempfile::TempDir,
    list: Arc<Connections>,
    /// Every wait asked for, in order.
    waits: Arc<Mutex<Vec<Duration>>>,
    /// A permit ends one wait.
    over: Arc<Semaphore>,
    clock: Arc<ManualClock>,
}

fn open() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let waits: Arc<Mutex<Vec<Duration>>> = Arc::default();
    let over = Arc::new(Semaphore::new(0));
    let (asked, ends) = (Arc::clone(&waits), Arc::clone(&over));
    let clock = Arc::new(ManualClock::at(1_700_000_000));
    let options = Options {
        clock: clock.clone(),
        child_env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        pause: Arc::new(move |wait| {
            asked.lock().unwrap().push(wait);
            let ends = Arc::clone(&ends);
            Box::pin(async move { ends.acquire().await.unwrap().forget() })
        }),
        ..Options::default()
    };
    let list = Connections::open(dir.path(), Arc::new(MemoryVault::default()), options).unwrap();
    Setup {
        dir,
        list,
        waits,
        over,
        clock,
    }
}

impl Setup {
    fn local(&self) -> String {
        let path = self.dir.path().join("stand-in.sh");
        test_support::write_executable(&path, SERVER);
        self.add(
            Server::Local {
                command: "/bin/sh".into(),
                args: vec![path.to_string_lossy().into_owned()],
            },
            None,
        )
    }

    fn add(&self, server: Server, token: Option<&str>) -> String {
        let new = NewConnection {
            name: "Notes".into(),
            key: None,
            server,
            token: token.map(str::to_string),
        };
        self.list.add(new).unwrap().id
    }

    /// Do `what`, then follow the changes until `id` is in `state`.
    async fn then(&self, id: &str, state: State, what: impl std::future::Future<Output = ()>) {
        let mut changes = self.list.subscribe();
        what.await;
        let wait = async {
            loop {
                match changes.recv().await {
                    Ok(change) if change.id == id && change.state == state => return,
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => panic!("the list stopped sending changes"),
                }
            }
        };
        within(&format!("{id} becoming {state:?}"), wait).await;
    }

    /// The first look at a connection just added.
    async fn until(&self, id: &str, state: State) {
        let mut changes = self.list.subscribe();
        let wait = async {
            while self.list.get(id).map(|c| c.state) != Some(state) {
                if let Err(RecvError::Closed) = changes.recv().await {
                    panic!("the list stopped sending changes");
                }
            }
        };
        within(&format!("{id} becoming {state:?}"), wait).await;
    }

    async fn stop(&self, id: &str) {
        self.list.call(id, "stop", json!({})).await.unwrap_err();
    }

    /// End the wait under way.
    async fn over(&self) {
        self.over.add_permits(1);
    }

    /// Wait until `n` waits were asked for, and give them.
    async fn waits(&self, n: usize) -> Vec<Duration> {
        let asked = async {
            while self.waits.lock().unwrap().len() < n {
                tokio::task::yield_now().await;
            }
        };
        within("the wait being asked for", asked).await;
        self.waits.lock().unwrap().clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_server_that_stops_is_failed_then_started_again() {
    let s = open();
    let id = s.local();
    s.until(&id, State::Ready).await;

    s.then(&id, State::Failed, s.stop(&id)).await;
    let lost = s.list.get(&id).unwrap();
    assert_eq!(lost.error.as_deref(), Some("The tool server stopped."));
    assert_eq!(lost.tools, 0);
    assert!(s.list.ready().is_empty());
    let refused = s.list.call(&id, "find", json!({})).await.unwrap_err();
    assert!(refused.contains("not connected"), "{refused}");
    assert_eq!(s.waits(1).await, [WAITS[0]]);

    s.then(&id, State::Ready, s.over()).await;
    assert_eq!(s.list.get(&id).unwrap().error, None);

    // It stops again without having answered a call: a longer wait.
    s.then(&id, State::Failed, s.stop(&id)).await;
    assert_eq!(s.waits(2).await[1], WAITS[1]);
    s.then(&id, State::Ready, s.over()).await;

    // Once it has answered one, the waits start over.
    let found = s.list.call(&id, "find", json!({})).await.unwrap();
    assert_eq!(found.text, "found");
    s.then(&id, State::Failed, s.stop(&id)).await;
    assert_eq!(s.waits(3).await[2], WAITS[0]);

    // Or once it has been ready for long.
    s.then(&id, State::Ready, s.over()).await;
    s.clock.advance(STEADY.as_secs() as i64);
    s.then(&id, State::Failed, s.stop(&id)).await;
    assert_eq!(s.waits(4).await[3], WAITS[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_try_that_fails_while_starting_is_followed_by_the_next() {
    let s = open();
    let id = s.local();
    s.until(&id, State::Ready).await;
    let broken = s.dir.path().join("stand-in.sh.broken");
    std::fs::write(&broken, "").unwrap();
    s.then(&id, State::Failed, s.stop(&id)).await;
    s.waits(1).await;
    s.then(&id, State::Failed, s.over()).await;
    assert_eq!(s.waits(2).await, WAITS[..2]);
    std::fs::remove_file(&broken).unwrap();
    s.then(&id, State::Ready, s.over()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_connection_is_not_tried_again() {
    let s = open();
    let id = s.local();
    s.until(&id, State::Ready).await;
    s.then(&id, State::Failed, s.stop(&id)).await;
    s.waits(1).await;
    s.list.remove(&id).await.unwrap();
    s.over().await;
    let taken = async {
        while s.over.available_permits() > 0 {
            tokio::task::yield_now().await;
        }
    };
    within("the wait ending", taken).await;
    assert!(s.list.list().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_server_that_is_down_or_forgets_the_session_is_tried_again() {
    let fake = fake::start().await;
    fake.state().accepted.push("tok-1".into());
    fake.state().down = true;
    let s = open();
    let id = s.add(Server::Remote { url: fake.url() }, Some("tok-1"));
    s.until(&id, State::Failed).await;
    let error = s.list.get(&id).unwrap().error.unwrap();
    assert!(error.contains("503"), "{error}");
    assert_eq!(s.waits(1).await, [WAITS[0]]);
    s.then(&id, State::Failed, s.over()).await;
    assert_eq!(s.waits(2).await[1], WAITS[1]);

    fake.state().down = false;
    s.then(&id, State::Ready, s.over()).await;

    // A session the server no longer knows is opened anew.
    fake.state().forgotten = true;
    let forgotten = async {
        let error = s.list.call(&id, "search", json!({})).await.unwrap_err();
        assert!(error.contains("ended the session"), "{error}");
    };
    s.then(&id, State::Failed, forgotten).await;
    fake.state().forgotten = false;
    s.waits(3).await;
    s.then(&id, State::Ready, s.over()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_server_is_tried_again_and_a_refused_token_is_not() {
    // A port that was free a moment ago, with nothing on it.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let s = open();
    let url = format!("http://127.0.0.1:{port}/tools");
    let away = s.add(Server::Remote { url }, None);
    s.until(&away, State::Failed).await;
    assert_eq!(s.waits(1).await.len(), 1);
    s.then(&away, State::Failed, s.over()).await;
    assert_eq!(s.waits(2).await, [WAITS[0], WAITS[1]]);

    let fake = fake::start().await;
    let refused = s.add(Server::Remote { url: fake.url() }, Some("wrong"));
    s.until(&refused, State::Failed).await;
    assert_eq!(s.waits.lock().unwrap().len(), 2);
}

/// Start a sign-in to `id` and refuse it on its page.
async fn refuse_sign_in(s: &Setup, id: &str) {
    let page = reqwest::Url::parse(&s.list.sign_in(id).await.unwrap()).unwrap();
    let query: std::collections::HashMap<_, _> = page.query_pairs().into_owned().collect();
    let back = format!(
        "{}?error=access_denied&state={}",
        query["redirect_uri"], query["state"]
    );
    reqwest::get(&back).await.unwrap();
    within("the sign-in ending", s.list.sign_ins_done()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_that_comes_to_nothing_leaves_a_ready_connection_alone() {
    let fake = fake::start().await;
    fake.state().accepted.push("tok-1".into());
    let s = open();
    let ready = s.add(Server::Remote { url: fake.url() }, Some("tok-1"));
    s.until(&ready, State::Ready).await;
    refuse_sign_in(&s, &ready).await;
    assert_eq!(s.list.get(&ready).unwrap().state, State::Ready);

    let waiting = s.add(Server::Remote { url: fake.url() }, None);
    s.until(&waiting, State::NeedsSignIn).await;
    refuse_sign_in(&s, &waiting).await;
    assert_eq!(s.list.get(&waiting).unwrap().state, State::Failed);
}
