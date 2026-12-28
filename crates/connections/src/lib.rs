// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tool servers the person connects, kept and spoken to by the engine.
//!
//! [`Connections`] keeps the list in `connections.json` (no secrets) and
//! each connection's secrets in a [`Vault`] (the Mac login keychain). It
//! starts a local server as a command with an allow-listed environment, or
//! reaches a remote one over HTTP (or the older event-stream transport,
//! [`sse`], for a catalogue entry marked so), signs in to a remote one
//! through the person's browser and a loopback page, and calls tools.
//! Every change of state is persisted first, then published. [`wire::Wire`] answers the
//! broker's `connections.*` calls; [`service::Service`] gives the harness
//! the connected apps. A connection to a server the [`catalogue`] knows is
//! signed in to as its entry says, with an app registered ahead of time
//! ([`clients`]) when the entry names one.

pub mod access;
mod address;
mod calls;
pub mod catalogue;
pub mod clients;
mod discovered;
pub mod facts;
mod granted;
pub mod http;
mod http_body;
mod http_listen;
pub mod inbox;
mod kept;
pub mod listing;
mod local;
pub mod loopback;
pub mod oauth;
mod options;
mod record;
pub mod recover;
pub mod resources;
pub mod rpc;
pub mod sandbox;
#[cfg(target_os = "linux")]
mod sandbox_linux;
pub mod sandbox_macos;
mod sandbox_reads;
pub mod service;
mod sign_in;
pub mod sse;
pub mod stdio;
mod store;
mod template;
mod watch;
pub mod wire;
mod wire_catalogue;

pub use loopback::SignInListener;
pub use options::Options;
pub use record::{Connection, NewConnection, Sandbox, Server, State, ToolInfo};
pub use resources::{ResourceInfo, ResourceUpdate};
pub use rpc::CallOutcome;
use vault::Vault;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use record::Record;
use rpc::{Failure, Session};
use store::Store;
use tokio::sync::broadcast;

struct Live {
    record: Record,
    state: State,
    error: Option<String>,
    tools: Vec<ToolInfo>,
    session: Option<Arc<Session>>,
    /// Bumped on each (re)connect, so a stale attempt never overwrites a
    /// newer one.
    attempt: u64,
    /// Tries since its server last answered a call ([`recover`]).
    tries: usize,
    /// When it last became ready, on the engine's monotonic clock.
    ready_at: Duration,
    /// The metadata address the server named when it asked for a sign-in.
    hint: Option<String>,
}

impl Live {
    fn view(&self) -> Connection {
        Connection {
            id: self.record.id.clone(),
            name: self.record.name.clone(),
            key: self.record.key.clone(),
            server: self.record.server.clone(),
            state: self.state,
            error: self.error.clone(),
            tools: self.tools.len() as u32,
        }
    }
}

/// The person's connections.
pub struct Connections {
    store: Store,
    vault: Arc<dyn Vault>,
    options: Options,
    live: Mutex<Vec<Live>>,
    events: broadcast::Sender<Connection>,
    /// Subscribed resources that changed ([`resources`]).
    updates: broadcast::Sender<ResourceUpdate>,
    next: AtomicU64,
    /// How many sign-ins are still finishing in the background.
    sign_ins: tokio::sync::watch::Sender<usize>,
    /// The current sign-in of each connection.
    kept: Arc<kept::Kept>,
}

/// Counts one background sign-in until it is dropped.
struct SignIn(tokio::sync::watch::Sender<usize>);

impl SignIn {
    fn start(count: &tokio::sync::watch::Sender<usize>) -> Self {
        count.send_modify(|n| *n += 1);
        Self(count.clone())
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Connections {
    /// Load the list from `dir` and start connecting each one.
    pub fn open(dir: &Path, vault: Arc<dyn Vault>, options: Options) -> Result<Arc<Self>, String> {
        let store = Store::new(dir);
        let live: Vec<Live> = store
            .load()?
            .into_iter()
            .map(|record| Live {
                record,
                state: State::Connecting,
                error: None,
                tools: Vec::new(),
                session: None,
                attempt: 0,
                tries: 0,
                ready_at: Duration::ZERO,
                hint: None,
            })
            .collect();
        let (events, _) = broadcast::channel(64);
        let kept = Arc::new(kept::Kept::default());
        for l in &live {
            kept.add(&l.record.id);
        }
        let this = Arc::new(Self {
            store,
            vault,
            options,
            live: Mutex::new(live),
            events,
            updates: broadcast::channel(64).0,
            next: AtomicU64::new(1),
            sign_ins: tokio::sync::watch::channel(0).0,
            kept,
        });
        let ids: Vec<String> = lock(&this.live)
            .iter()
            .map(|l| l.record.id.clone())
            .collect();
        for id in ids {
            Arc::clone(&this).connect(id);
        }
        Ok(this)
    }

    /// Each change to a connection, as it happens.
    pub fn subscribe(&self) -> broadcast::Receiver<Connection> {
        self.events.subscribe()
    }

    /// Wait until every sign-in started so far has finished, kept or not.
    pub async fn sign_ins_done(&self) {
        let mut count = self.sign_ins.subscribe();
        let _ = count.wait_for(|n| *n == 0).await;
    }

    pub fn list(&self) -> Vec<Connection> {
        lock(&self.live).iter().map(Live::view).collect()
    }

    pub fn get(&self, id: &str) -> Option<Connection> {
        lock(&self.live)
            .iter()
            .find(|l| l.record.id == id)
            .map(Live::view)
    }

    /// Whether `connection` is signed in to as a catalogue entry whose
    /// server has been checked, so the engine vouches for who operates it.
    /// A custom connection, or one to an unchecked entry, is not.
    pub fn reviewed(&self, connection: &Connection) -> bool {
        self.options
            .catalogue
            .lookup(connection.key.as_deref(), &connection.server)
            .is_some_and(|entry| !entry.unchecked)
    }

    /// Keep a new connection, then start connecting it.
    pub fn add(self: &Arc<Self>, new: NewConnection) -> Result<Connection, String> {
        if new.name.trim().is_empty() {
            return Err("A connection needs a name.".into());
        }
        match &new.server {
            Server::Remote { url } => {
                if !(url.starts_with("https://") || address::is_loopback_url(url)) {
                    return Err("A tool server's address must start with https://.".into());
                }
            }
            Server::Local { command, .. } if command.trim().is_empty() => {
                return Err("A local tool server needs a command.".into())
            }
            Server::Local { .. } => {}
        }
        // An entry listed as coming soon cannot be added, in the words it is
        // listed with.
        let catalogue = &self.options.catalogue;
        if let Some(entry) = catalogue.lookup(new.key.as_deref(), &new.server) {
            if let listing::Availability::ComingSoon { reason } = catalogue.availability(entry) {
                return Err(reason);
            }
        }
        let id = self.mint();
        let had_token = new.token.is_some();
        if let Some(token) = &new.token {
            self.vault
                .set(&vault::names::connection_token(&id), token.as_bytes())?;
        }
        let record = Record {
            id: id.clone(),
            name: new.name,
            key: new.key,
            server: new.server,
            sandbox: None,
        };
        let view = {
            let mut live = lock(&self.live);
            let mut records: Vec<Record> = live.iter().map(|l| l.record.clone()).collect();
            records.push(record.clone());
            // Persist, then publish. A list that could not be saved takes
            // the token kept for it away again: nothing is left that no
            // connection names.
            if let Err(e) = self.store.save(&records) {
                if had_token {
                    let _ = self.vault.delete(&vault::names::connection_token(&id));
                }
                return Err(e);
            }
            self.kept.add(&id);
            live.push(Live {
                record,
                state: State::Connecting,
                error: None,
                tools: Vec::new(),
                session: None,
                attempt: 0,
                tries: 0,
                ready_at: Duration::ZERO,
                hint: None,
            });
            live.last().map(Live::view).expect("just pushed")
        };
        let _ = self.events.send(view.clone());
        Arc::clone(self).connect(id);
        Ok(view)
    }

    /// Forget a connection, its secrets and its session.
    pub async fn remove(&self, id: &str) -> Result<(), String> {
        let session = {
            let mut live = lock(&self.live);
            let Some(at) = live.iter().position(|l| l.record.id == id) else {
                return Err(format!("There is no connection {id}."));
            };
            let records: Vec<Record> = live
                .iter()
                .filter(|l| l.record.id != id)
                .map(|l| l.record.clone())
                .collect();
            self.store.save(&records)?;
            live.remove(at).session
        };
        self.kept.remove(id, || {
            let _ = self.vault.delete(&vault::names::connection_token(id));
            let _ = self.vault.delete(&vault::names::connection_sign_in(id));
        });
        if let Some(session) = session {
            session.close().await;
        }
        local::forget(self.store.dir(), id);
        Ok(())
    }

    /// Start a remote server's sign-in: the page to open in the person's
    /// browser. The outcome arrives as a change to the connection.
    pub async fn sign_in(self: &Arc<Self>, id: &str) -> Result<String, String> {
        let (url, hint, entry) = {
            let live = lock(&self.live);
            let l = live
                .iter()
                .find(|l| l.record.id == id)
                .ok_or_else(|| format!("There is no connection {id}."))?;
            match &l.record.server {
                Server::Remote { url } => (url.clone(), l.hint.clone(), self.entry(&l.record)),
                Server::Local { .. } => {
                    return Err("A local tool server has no browser sign-in.".into())
                }
            }
        };
        if let Some(entry) = &entry {
            entry.may_sign_in()?;
        }
        let (page, pending) =
            sign_in::start(&self.options, entry.as_ref(), &url, hint.as_deref()).await?;
        let browser = pending.url()?;
        let this = Arc::clone(self);
        let id = id.to_string();
        let counted = SignIn::start(&self.sign_ins);
        tokio::spawn(async move {
            let _counted = counted;
            let done = match page.code(&pending.state).await {
                Ok(code) => {
                    let clock = &*this.options.clock;
                    pending.finish(&this.options.client, &code, clock).await
                }
                Err(e) => Err(e),
            };
            let kept = match done {
                Ok(grant) => {
                    let keeper = Arc::clone(&this);
                    let id = id.clone();
                    tokio::task::spawn_blocking(move || keeper.keep_sign_in(&id, &grant))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                }
                Err(e) => Err(e),
            };
            match kept {
                Ok(()) => this.connect(id),
                Err(e) => this.not_signed_in(&id, e),
            }
        });
        Ok(browser)
    }

    /// Keep a finished sign-in's grant, on a blocking thread, as the
    /// connection's new sign-in. Written only while the connection is
    /// still there, under the lock `remove` clears the vault under, so a
    /// sign-in that finishes after a remove keeps no credential.
    fn keep_sign_in(&self, id: &str, grant: &oauth::Grant) -> Result<(), String> {
        let bytes = serde_json::to_vec(grant).map_err(|e| e.to_string())?;
        let name = vault::names::connection_sign_in(id);
        match self.kept.sign_in(id, || self.vault.set(&name, &bytes))? {
            true => Ok(()),
            false => Err(format!("There is no connection {id}.")),
        }
    }

    /// The catalogue entry `record` is signed in to as, if any.
    fn entry(&self, record: &Record) -> Option<catalogue::Entry> {
        let server = &record.server;
        self.options
            .catalogue
            .lookup(record.key.as_deref(), server)
            .cloned()
    }

    /// A new connection id, from the engine's clock and a count, never
    /// one already in the list.
    fn mint(&self) -> String {
        let now = self.options.clock.now_unix();
        loop {
            let n = self.next.fetch_add(1, Ordering::Relaxed);
            let id = format!("conn-{now:x}-{n}");
            if !lock(&self.live).iter().any(|l| l.record.id == id) {
                return id;
            }
        }
    }

    fn set_state(&self, id: &str, state: State, error: Option<String>, hint: Option<String>) {
        let view = {
            let mut live = lock(&self.live);
            let Some(l) = live.iter_mut().find(|l| l.record.id == id) else {
                return;
            };
            l.state = state;
            l.error = error;
            if hint.is_some() {
                l.hint = hint;
            }
            if state != State::Ready {
                l.session = None;
                l.tools.clear();
            }
            l.view()
        };
        let _ = self.events.send(view);
    }

    /// How a remote connection authenticates: a pasted token, a sign-in,
    /// or nothing.
    fn bearer(
        &self,
        id: &str,
        entry: Option<&catalogue::Entry>,
    ) -> Result<Option<Arc<dyn http::Bearer>>, String> {
        if let Some(token) = self.vault.get(&vault::names::connection_token(id))? {
            let token = String::from_utf8(token).map_err(|_| "a token that is not text")?;
            return Ok(Some(match entry {
                Some(entry) => entry.pasted(token),
                None => Arc::new(http::Pasted(token)),
            }));
        }
        let name = vault::names::connection_sign_in(id);
        let (generation, read) = self.kept.read(id, || self.vault.get(&name));
        let Some(bytes) = read? else {
            return Ok(None);
        };
        let grant: oauth::Grant = serde_json::from_slice(&bytes)
            .map_err(|_| "The saved sign-in could not be read; sign in again.".to_string())?;
        Ok(Some(Arc::new(granted::Granted::new(
            (Arc::clone(&self.vault), Arc::clone(&self.kept)),
            self.options.client.clone(),
            Arc::clone(&self.options.clock),
            (id.to_string(), generation, name),
            grant,
        ))))
    }

    async fn open_session(&self, record: &Record) -> Result<Session, Failure> {
        let id = &record.id;
        let transport: Box<dyn rpc::Transport> = match &record.server {
            Server::Local { command, args } => {
                let env = &self.options.child_env;
                Box::new(local::start(self.store.dir(), record, command, args, env)?)
            }
            Server::Remote { url } => {
                let entry = self.entry(record);
                let bearer = self.bearer(id, entry.as_ref()).map_err(Failure::Failed)?;
                let (client, url) = (self.options.client.clone(), url.clone());
                match entry.map(|e| e.transport) {
                    Some(catalogue::Transport::Sse) => {
                        Box::new(sse::Sse::connect(client, url, bearer).await?)
                    }
                    _ => Box::new(http::Http::new(client, url, bearer)),
                }
            }
        };
        let peer = inbox::Peer {
            connection: id.clone(),
            name: record.name.clone(),
            elicitation: self.options.elicitation.clone(),
        };
        Session::open_with(transport, peer).await
    }

    /// (Re)connect in the background.
    fn connect(self: Arc<Self>, id: String) {
        let (record, attempt, view) = {
            let mut live = lock(&self.live);
            let Some(l) = live.iter_mut().find(|l| l.record.id == id) else {
                return;
            };
            l.attempt += 1;
            l.state = State::Connecting;
            l.error = None;
            (l.record.clone(), l.attempt, l.view())
        };
        let _ = self.events.send(view);
        tokio::spawn(async move {
            let mut notices = None;
            let result = match self.open_session(&record).await {
                Ok(session) => match session.tools().await {
                    Ok(mut tools) => {
                        notices = session.take_events();
                        if let Some(entry) = self.entry(&record) {
                            entry.mark(&mut tools);
                        }
                        Ok((session, tools))
                    }
                    Err(e) => {
                        session.close().await;
                        Err(e)
                    }
                },
                Err(e) => Err(e),
            };
            if self.settle(&id, attempt, result) {
                if let Some(notices) = notices {
                    let list = Arc::downgrade(&self);
                    tokio::spawn(watch::notices(list, id, attempt, notices));
                }
            }
        });
    }

    /// Keep what an attempt to connect found; true if it made the
    /// connection ready.
    fn settle(
        self: &Arc<Self>,
        id: &str,
        attempt: u64,
        result: Result<(Session, Vec<ToolInfo>), Failure>,
    ) -> bool {
        let ready = result.is_ok();
        let refused = matches!(result, Err(Failure::TokenRefused));
        let mut again = matches!(result, Err(Failure::Away(_)));
        let view = {
            let mut live = lock(&self.live);
            let Some(l) = live.iter_mut().find(|l| l.record.id == id) else {
                return false;
            };
            if l.attempt != attempt {
                return false;
            }
            // One already being tried again is, whatever way this try failed.
            again |= l.tries > 0 && matches!(result, Err(Failure::Failed(_)));
            match result {
                Ok((session, tools)) => {
                    l.state = State::Ready;
                    l.ready_at = self.options.clock.monotonic();
                    l.error = None;
                    l.tools = tools;
                    l.session = Some(Arc::new(session));
                }
                Err(Failure::SignIn(hint)) => {
                    l.state = State::NeedsSignIn;
                    l.error = None;
                    l.hint = hint;
                }
                Err(Failure::TokenRefused) => {
                    l.state = State::Failed;
                    l.error = Some(rpc::TOKEN_REFUSED.into());
                }
                Err(Failure::Failed(e) | Failure::Away(e)) => {
                    l.state = State::Failed;
                    l.error = Some(e);
                }
            }
            l.view()
        };
        if refused {
            // A superseded attempt returned above without deleting anything.
            let _ = self.vault.delete(&vault::names::connection_token(id));
        }
        let _ = self.events.send(view);
        if again {
            self.try_later(id, attempt);
        }
        ready
    }
}
