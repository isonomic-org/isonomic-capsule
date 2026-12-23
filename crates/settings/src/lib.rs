// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the window and each app keep through the engine, by key: the
//! engine's side of the SDK's `settings` interface.
//!
//! - **A scope** ([`Scope`]) is the window's own or one app's: a set of
//!   keys, each holding one JSON value. Who may reach which scope is the
//!   caller's check; the engine knows nothing of what a key means.
//! - **Kept** in `registry.db`, one row per key, with the person's other
//!   data.
//! - **Live.** [`Settings::subscribe`] gives a scope as it is, then every
//!   later change to it, whoever made it. A change is published on the
//!   registry's writer thread, right after its commit: subscribers hear of
//!   changes in the order they were stored, a change is published even if
//!   its caller stopped waiting, and none falls between a snapshot and the
//!   changes that follow it.
//! - **Setting the same value again,** or removing a key that holds
//!   nothing, changes nothing and tells no subscriber.
//!
//! Not on the wire yet: the calls come with the SDK version that has them
//! (`docs/status/settings.md`).

mod rules;

use isonomic_proto::{ErrorCode, WireError};
use registry::Store;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use tokio::sync::broadcast;

pub use rules::{MAX_KEYS, MAX_KEY_BYTES, MAX_VALUE_BYTES};

/// How many changes a subscriber may fall behind before it misses some.
const FEED: usize = 256;

/// Whose keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// The window's own.
    Window,
    /// The app's with this id.
    App(String),
}

impl Scope {
    /// The scope's name in the table; the window's is empty.
    fn column(&self) -> Result<String, WireError> {
        match self {
            Scope::Window => Ok(String::new()),
            Scope::App(id) if id.is_empty() => Err(WireError::new(
                ErrorCode::BadRequest,
                "an app's id must not be empty",
            )),
            Scope::App(id) => Ok(id.clone()),
        }
    }
}

/// One key and its value.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub key: String,
    pub value: Value,
}

/// One stored change: the key's new value, or `None` when it was removed.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub scope: Scope,
    pub key: String,
    pub value: Option<Value>,
}

/// What a [`Feed`] gives next.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Change(Change),
    /// The subscriber fell behind and missed this many changes, to any
    /// scope: subscribe again and start from the new snapshot.
    Missed(u64),
    /// The engine's settings are gone.
    Closed,
}

/// The later changes to one scope.
pub struct Feed {
    scope: Scope,
    changes: broadcast::Receiver<Change>,
}

impl Feed {
    pub async fn next(&mut self) -> Next {
        loop {
            match self.changes.recv().await {
                Ok(change) if change.scope == self.scope => return Next::Change(change),
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(n)) => return Next::Missed(n),
                Err(broadcast::error::RecvError::Closed) => return Next::Closed,
            }
        }
    }
}

/// Every scope's settings, over the registry.
pub struct Settings {
    store: Store,
    changes: broadcast::Sender<Change>,
}

fn unread(error: rusqlite::Error) -> WireError {
    let message = format!("the settings could not be read: {error}");
    WireError::new(ErrorCode::Internal, message)
}

fn unsaved(error: rusqlite::Error) -> WireError {
    let message = format!("the setting could not be saved: {error}");
    WireError::new(ErrorCode::Internal, message)
}

/// What `key` holds. Text that is not JSON (an edited or damaged row)
/// reads as nothing, so it can be set again.
fn held(conn: &Connection, app: &str, key: &str) -> rusqlite::Result<Option<Value>> {
    let text: Option<String> = conn
        .prepare_cached("SELECT value FROM settings WHERE app = ?1 AND key = ?2")?
        .query_row(params![app, key], |r| r.get(0))
        .optional()?;
    Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
}

/// Every key of a scope, in key order.
fn all(conn: &Connection, app: &str) -> rusqlite::Result<Vec<Setting>> {
    let mut rows =
        conn.prepare_cached("SELECT key, value FROM settings WHERE app = ?1 ORDER BY key")?;
    let rows = rows.query_map([app], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
    let mut settings = Vec::new();
    for row in rows {
        let (key, text) = row?;
        if let Ok(value) = serde_json::from_str(&text) {
            settings.push(Setting { key, value });
        }
    }
    Ok(settings)
}

impl Settings {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            changes: broadcast::channel(FEED).0,
        }
    }

    /// What `key` holds in `scope`, if anything.
    pub async fn get(&self, scope: &Scope, key: &str) -> Result<Option<Value>, WireError> {
        let app = scope.column()?;
        rules::check_key(key)?;
        let key = key.to_string();
        let read = self.store.read(move |conn| held(conn, &app, &key));
        read.await.map_err(unread)
    }

    /// Every key of `scope`, in key order.
    pub async fn list(&self, scope: &Scope) -> Result<Vec<Setting>, WireError> {
        let app = scope.column()?;
        let read = self.store.read(move |conn| all(conn, &app));
        read.await.map_err(unread)
    }

    /// Keep `value` under `key`, in place of what was there. A new key in
    /// a scope that holds [`MAX_KEYS`] is `too_large`.
    pub async fn set(&self, scope: &Scope, key: &str, value: Value) -> Result<(), WireError> {
        let app = scope.column()?;
        rules::check_key(key)?;
        let text = rules::check_value(&value)?;
        let changes = self.changes.clone();
        let change = Change {
            scope: scope.clone(),
            key: key.to_string(),
            value: Some(value),
        };
        let write = self.store.write(move |conn| {
            let tx = conn.transaction()?;
            let key = &change.key;
            if held(&tx, &app, key)? == change.value {
                return Ok(true);
            }
            // Counted without this key, so replacing a value always fits.
            let others: usize = tx
                .prepare_cached("SELECT count(*) FROM settings WHERE app = ?1 AND key <> ?2")?
                .query_row(params![app, key], |r| r.get(0))?;
            if others >= MAX_KEYS {
                return Ok(false);
            }
            tx.prepare_cached(
                "INSERT INTO settings (app, key, value) VALUES (?1, ?2, ?3)
                 ON CONFLICT (app, key) DO UPDATE SET value = excluded.value",
            )?
            .execute(params![app, key, text])?;
            tx.commit()?;
            // Nobody listening is not an error.
            let _ = changes.send(change);
            Ok(true)
        });
        match write.await.map_err(unsaved)? {
            true => Ok(()),
            false => Err(WireError::new(
                ErrorCode::TooLarge,
                format!("at most {MAX_KEYS} settings are kept here"),
            )),
        }
    }

    /// Remove `key`; done too when it holds nothing.
    pub async fn remove(&self, scope: &Scope, key: &str) -> Result<(), WireError> {
        let app = scope.column()?;
        rules::check_key(key)?;
        let changes = self.changes.clone();
        let change = Change {
            scope: scope.clone(),
            key: key.to_string(),
            value: None,
        };
        let write = self.store.write(move |conn| {
            let removed = conn
                .prepare_cached("DELETE FROM settings WHERE app = ?1 AND key = ?2")?
                .execute(params![app, change.key])?;
            if removed > 0 {
                let _ = changes.send(change);
            }
            Ok(())
        });
        write.await.map_err(unsaved)
    }

    /// `scope` as it is, and every change to it from then on.
    pub async fn subscribe(&self, scope: &Scope) -> Result<(Vec<Setting>, Feed), WireError> {
        let app = scope.column()?;
        let changes = self.changes.clone();
        // On the writer thread, where changes are stored and published, so
        // each is either in the snapshot or in the feed.
        let read = self
            .store
            .write(move |conn| Ok((all(conn, &app)?, changes.subscribe())));
        let (now, changes) = read.await.map_err(unread)?;
        let scope = scope.clone();
        Ok((now, Feed { scope, changes }))
    }
}
