// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tool servers the person connects, kept and spoken to by the engine.
//!
//! [`Connections`] keeps the list in `connections.json` (no secrets) and
//! each connection's secrets in a [`Vault`] (the Mac login keychain). It
//! starts a local server as a command with an allow-listed environment, or
//! reaches a remote one over HTTP, signs in to a remote one through the
//! person's browser and a loopback page, and calls tools. Every change of
//! state is persisted first, then published. [`wire::Wire`] answers the
//! broker's `connections.*` calls; [`service::Service`] gives the harness
//! the connected apps. A connection to a server the [`catalogue`] knows is
//! signed in to as its entry says.

mod address;
pub mod catalogue;
pub mod http;
mod loopback;
pub mod oauth;
mod record;
pub mod rpc;
pub mod service;
pub mod stdio;
mod store;
mod vault;
pub mod wire;

pub use record::{Connection, NewConnection, Server, State, ToolInfo};
pub use rpc::CallOutcome;
pub use vault::{MacVault, MemoryVault, Vault};

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use record::Record;
use rpc::{BoxFuture, Failure, Session};
use store::Store;
use tokio::sync::broadcast;

/// How the engine starts and reaches servers.
#[derive(Clone, Debug)]
pub struct Options {
    /// The whole environment a local server starts with.
    pub child_env: Vec<(String, String)>,
    /// The HTTP client for remote servers and sign-ins.
    pub client: reqwest::Client,
    /// The known servers (by default, the built-in ones).
    pub catalogue: catalogue::Catalogue,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            child_env: Vec::new(),
            client: http::client(),
            catalogue: catalogue::Catalogue::builtin(),
        }
    }
}

struct Live {
    record: Record,
    state: State,
    error: Option<String>,
    tools: Vec<ToolInfo>,
    session: Option<Arc<Session>>,
    /// Bumped on each (re)connect, so a stale attempt never overwrites a
    /// newer one.
    attempt: u64,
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
    next: AtomicU64,
    /// How many sign-ins are still finishing in the background.
    sign_ins: tokio::sync::watch::Sender<usize>,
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

/// A remote connection's sign-in, read from the vault and refreshed there.
struct Granted {
    vault: Arc<dyn Vault>,
    client: reqwest::Client,
    name: String,
    grant: tokio::sync::Mutex<oauth::Grant>,
    token: Mutex<String>,
}

impl http::Bearer for Granted {
    fn token(&self) -> Option<String> {
        Some(lock(&self.token).clone())
    }

    fn refresh(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            let mut grant = self.grant.lock().await;
            if oauth::refresh(&self.client, &mut grant).await.is_err() {
                return false;
            }
            let Ok(bytes) = serde_json::to_vec(&*grant) else {
                return false;
            };
            if self.vault.set(&self.name, &bytes).is_err() {
                return false;
            }
            *lock(&self.token) = grant.access_token.clone();
            true
        })
    }
}

impl Connections {
    /// Load the list from `dir` and start connecting each one.
    pub fn open(dir: &Path, vault: Arc<dyn Vault>, options: Options) -> Result<Arc<Self>, String> {
        let store = Store::new(dir);
        let live = store
            .load()?
            .into_iter()
            .map(|record| Live {
                record,
                state: State::Connecting,
                error: None,
                tools: Vec::new(),
                session: None,
                attempt: 0,
                hint: None,
            })
            .collect();
        let (events, _) = broadcast::channel(64);
        let this = Arc::new(Self {
            store,
            vault,
            options,
            live: Mutex::new(live),
            events,
            next: AtomicU64::new(1),
            sign_ins: tokio::sync::watch::channel(0).0,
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
        let id = self.mint();
        if let Some(token) = &new.token {
            self.vault.set(&vault::token_name(&id), token.as_bytes())?;
        }
        let record = Record {
            id: id.clone(),
            name: new.name,
            key: new.key,
            server: new.server,
        };
        let view = {
            let mut live = lock(&self.live);
            let mut records: Vec<Record> = live.iter().map(|l| l.record.clone()).collect();
            records.push(record.clone());
            // Persist, then publish.
            self.store.save(&records)?;
            live.push(Live {
                record,
                state: State::Connecting,
                error: None,
                tools: Vec::new(),
                session: None,
                attempt: 0,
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
        let _ = self.vault.delete(&vault::token_name(id));
        let _ = self.vault.delete(&vault::sign_in_name(id));
        if let Some(session) = session {
            session.close().await;
        }
        Ok(())
    }

    /// The tools a connection offers (none until it is ready).
    pub fn tools(&self, id: &str) -> Result<Vec<ToolInfo>, String> {
        lock(&self.live)
            .iter()
            .find(|l| l.record.id == id)
            .map(|l| l.tools.clone())
            .ok_or_else(|| format!("There is no connection {id}."))
    }

    /// Every ready connection with its tools.
    pub fn ready(&self) -> Vec<(Connection, Vec<ToolInfo>)> {
        lock(&self.live)
            .iter()
            .filter(|l| l.state == State::Ready)
            .map(|l| (l.view(), l.tools.clone()))
            .collect()
    }

    /// Call `tool` on a ready connection with `arguments`, a JSON object.
    pub async fn call(
        &self,
        id: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<CallOutcome, String> {
        let session = {
            let live = lock(&self.live);
            let l = live
                .iter()
                .find(|l| l.record.id == id)
                .ok_or_else(|| format!("There is no connection {id}."))?;
            if !l.tools.iter().any(|t| t.name == tool) {
                return Err(format!("{} has no tool {tool}.", l.record.name));
            }
            l.session
                .clone()
                .ok_or_else(|| format!("{} is not connected.", l.record.name))?
        };
        match session.call(tool, arguments).await {
            Ok(out) => Ok(out),
            Err(Failure::SignIn(hint)) => {
                self.set_state(id, State::NeedsSignIn, None, hint);
                Err("The connection needs a sign-in again.".into())
            }
            Err(Failure::TokenRefused) => {
                self.token_refused(id);
                Err(rpc::TOKEN_REFUSED.into())
            }
            Err(Failure::Failed(message)) => Err(message),
        }
    }

    /// The server refused the pasted token: it is not kept, and the
    /// connection fails saying so, until the person pastes a new one.
    fn token_refused(&self, id: &str) {
        let _ = self.vault.delete(&vault::token_name(id));
        self.set_state(id, State::Failed, Some(rpc::TOKEN_REFUSED.into()), None);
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
        let client = &self.options.client;
        let mut endpoints = oauth::discover(client, &url, hint.as_deref()).await?;
        if let Some(entry) = &entry {
            entry.scope(&mut endpoints);
        }
        let page = loopback::Loopback::bind().await?;
        let redirect = page.redirect();
        let (client_id, secret) = oauth::register(client, &endpoints, &redirect).await?;
        let pending = oauth::Pending::new(endpoints, client_id, secret, redirect)?;
        let browser = pending.url()?;
        let this = Arc::clone(self);
        let id = id.to_string();
        let counted = SignIn::start(&self.sign_ins);
        tokio::spawn(async move {
            let _counted = counted;
            let done = match page.code(&pending.state).await {
                Ok(code) => pending.finish(&this.options.client, &code).await,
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
                Err(e) => this.set_state(&id, State::Failed, Some(e), None),
            }
        });
        Ok(browser)
    }

    /// Keep a finished sign-in's grant. Run on a blocking thread, with no
    /// lock held across the vault write. The connection is looked up after
    /// the write: if `remove` took it meanwhile, the grant is deleted again,
    /// so a sign-in that finishes after a remove keeps no credential.
    /// `remove` drops the connection from the list before it clears the
    /// vault, so either it or this check sees the write.
    fn keep_sign_in(&self, id: &str, grant: &oauth::Grant) -> Result<(), String> {
        let bytes = serde_json::to_vec(grant).map_err(|e| e.to_string())?;
        let name = vault::sign_in_name(id);
        self.vault.set(&name, &bytes)?;
        if lock(&self.live).iter().any(|l| l.record.id == id) {
            return Ok(());
        }
        let _ = self.vault.delete(&name);
        Err(format!("There is no connection {id}."))
    }

    /// The catalogue entry `record` is signed in to as, if any.
    fn entry(&self, record: &Record) -> Option<catalogue::Entry> {
        let server = &record.server;
        self.options
            .catalogue
            .lookup(record.key.as_deref(), server)
            .cloned()
    }

    fn mint(&self) -> String {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        format!("conn-{now:x}-{n}")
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
        if let Some(token) = self.vault.get(&vault::token_name(id))? {
            let token = String::from_utf8(token).map_err(|_| "a token that is not text")?;
            return Ok(Some(match entry {
                Some(entry) => entry.pasted(token),
                None => Arc::new(http::Pasted(token)),
            }));
        }
        let name = vault::sign_in_name(id);
        let Some(bytes) = self.vault.get(&name)? else {
            return Ok(None);
        };
        let grant: oauth::Grant = serde_json::from_slice(&bytes)
            .map_err(|_| "The saved sign-in could not be read; sign in again.".to_string())?;
        Ok(Some(Arc::new(Granted {
            vault: Arc::clone(&self.vault),
            client: self.options.client.clone(),
            name,
            token: Mutex::new(grant.access_token.clone()),
            grant: tokio::sync::Mutex::new(grant),
        })))
    }

    async fn open_session(&self, record: &Record) -> Result<Session, Failure> {
        let id = &record.id;
        let transport: Box<dyn rpc::Transport> = match &record.server {
            Server::Local { command, args } => Box::new(stdio::StdioServer::start(
                command,
                args,
                &self.options.child_env,
            )?),
            Server::Remote { url } => {
                let entry = self.entry(record);
                let bearer = self.bearer(id, entry.as_ref()).map_err(Failure::Failed)?;
                let client = self.options.client.clone();
                Box::new(http::Http::new(client, url.clone(), bearer))
            }
        };
        Session::open(transport).await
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
            let result = match self.open_session(&record).await {
                Ok(session) => match session.tools().await {
                    Ok(mut tools) => {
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
            self.settle(&id, attempt, result);
        });
    }

    fn settle(&self, id: &str, attempt: u64, result: Result<(Session, Vec<ToolInfo>), Failure>) {
        let refused = matches!(result, Err(Failure::TokenRefused));
        let view = {
            let mut live = lock(&self.live);
            let Some(l) = live.iter_mut().find(|l| l.record.id == id) else {
                return;
            };
            if l.attempt != attempt {
                return;
            }
            match result {
                Ok((session, tools)) => {
                    l.state = State::Ready;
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
                Err(Failure::Failed(e)) => {
                    l.state = State::Failed;
                    l.error = Some(e);
                }
            }
            l.view()
        };
        if refused {
            // A superseded attempt returned above without deleting anything.
            let _ = self.vault.delete(&vault::token_name(id));
        }
        let _ = self.events.send(view);
    }
}
