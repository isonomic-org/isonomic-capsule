// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The desktop's secret service on Linux, reached over the session bus:
//! each secret is an item in the default collection, found by the same
//! service and account names the Mac keychain uses, so a secret kept
//! lasts across restarts.
//!
//! One connection, one call at a time. A lost connection is opened again
//! once. Every read and write waits a bounded time ([`Waits`]); a service
//! that stops answering is left alone for a while, and calls meanwhile
//! fail at once instead of each waiting in turn. A locked key store is refused in plain words: unlocking it is
//! the person's to do, in the desktop, and no prompt is run from here.
//! A secret's value is never part of an error.

use std::fmt;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use zeroize::Zeroizing;

use crate::dbus::message::NO_ANSWER;
use crate::dbus::{Connection, Error, Value};
use crate::{names, Keychain, Vault};

const DESTINATION: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const LABEL: &str = "org.freedesktop.Secret.Item.Label";
const ATTRIBUTES: &str = "org.freedesktop.Secret.Item.Attributes";
const IS_LOCKED: &str = "org.freedesktop.Secret.Error.IsLocked";
const NO_SUCH_OBJECT: &str = "org.freedesktop.Secret.Error.NoSuchObject";
/// The object path that means "none".
const NONE: &str = "/";
const CONTENT_TYPE: &str = "application/octet-stream";

/// What a locked key store is refused with.
pub const LOCKED: &str = "the key store is locked: unlock it, then try again";

/// What a call is refused with while the service is left alone.
pub const NOT_ANSWERING: &str =
    "the desktop's secret service is not answering: try again in a minute";

/// How long the secret service is waited for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waits {
    /// Each read and write while it is first opened.
    pub open: Duration,
    /// Each read and write of a call, and of opening it again.
    pub call: Duration,
    /// How long it is left alone once it did not answer in time.
    pub quiet: Duration,
}

impl Default for Waits {
    /// A short wait at the engine's start, so a hung service cannot hold
    /// it up; a few seconds a call; a minute's quiet.
    fn default() -> Self {
        Waits {
            open: Duration::from_secs(2),
            call: Duration::from_secs(5),
            quiet: Duration::from_secs(60),
        }
    }
}

/// The desktop's secret service at one bus address.
pub struct SecretService {
    address: String,
    waits: Waits,
    session: Mutex<Option<Session>>,
    /// Until when calls fail at once: the service did not answer in time.
    quiet_until: Mutex<Option<Instant>>,
}

impl fmt::Debug for SecretService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretService")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

impl SecretService {
    /// The secret service on the bus at `address`, once it has answered
    /// `OpenSession`.
    pub fn open(address: &str) -> Result<SecretService, String> {
        Self::open_with(address, Waits::default())
    }

    /// [`SecretService::open`], waiting as long as `waits` says.
    pub fn open_with(address: &str, waits: Waits) -> Result<SecretService, String> {
        let mut session = Session::open(address, waits.open).map_err(words)?;
        session.bus.set_wait(waits.call).map_err(words)?;
        Ok(SecretService {
            address: address.to_owned(),
            waits,
            session: Mutex::new(Some(session)),
            quiet_until: Mutex::new(None),
        })
    }

    /// Whether the service is being left alone: it did not answer in time
    /// a short while ago.
    fn quiet(&self) -> bool {
        let mut until = self.quiet_until.lock().unwrap_or_else(|p| p.into_inner());
        match *until {
            Some(when) if Instant::now() < when => true,
            Some(_) => {
                *until = None;
                false
            }
            None => false,
        }
    }

    fn leave_alone(&self) {
        let mut until = self.quiet_until.lock().unwrap_or_else(|p| p.into_inner());
        *until = Instant::now().checked_add(self.waits.quiet);
    }

    /// Run `op` on the session, opening one when there is none. When the
    /// connection turns out to be lost, open another and run `op` once
    /// more.
    fn with<T>(&self, op: impl Fn(&mut Session) -> Result<T, Error>) -> Result<T, String> {
        if self.quiet() {
            return Err(NOT_ANSWERING.into());
        }
        let mut session: MutexGuard<'_, Option<Session>> =
            self.session.lock().unwrap_or_else(|p| p.into_inner());
        // A call that waited behind one that gave up fails at once too.
        if self.quiet() {
            return Err(NOT_ANSWERING.into());
        }
        let mut again = true;
        loop {
            let result = match session.take() {
                Some(open) => Ok(open),
                None => Session::open(&self.address, self.waits.call),
            }
            .and_then(|mut open| {
                let result = op(&mut open);
                // A connection that failed mid-call is not used again.
                if !open.bus.is_broken() {
                    *session = Some(open);
                }
                result
            });
            match result {
                Err(Error::Lost(_)) if again => again = false,
                Err(Error::Failed(e)) if e == NO_ANSWER => {
                    self.leave_alone();
                    return Err(words(Error::Failed(e)));
                }
                other => return other.map_err(words),
            }
        }
    }
}

impl Vault for SecretService {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.with(|session| session.get(name))
    }

    fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
        self.with(|session| session.set(name, value))
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        self.with(|session| session.delete(name))
    }

    fn put_once(&self, name: &str, value: &[u8]) -> Result<(), String> {
        // One hold of the connection for the look and the put.
        self.with(|session| {
            if !session.items(name)?.is_empty() {
                return Err(Error::Failed(names::already_kept(name)));
            }
            session.set(name, value)
        })
    }
}

/// An error in the words a person reads.
fn words(error: Error) -> String {
    match error {
        Error::Reply { name, .. } if name == IS_LOCKED => LOCKED.into(),
        Error::Reply { .. } => format!("the desktop's secret service answered {error}"),
        Error::Lost(_) => format!("the desktop's secret service went away: {error}"),
        Error::Failed(e) if e == NO_ANSWER => {
            format!("the desktop's secret service did not answer in time ({e})")
        }
        Error::Failed(e) => e,
    }
}

fn locked() -> Error {
    Error::Failed(LOCKED.into())
}

fn odd(what: &str) -> Error {
    Error::Failed(format!(
        "the desktop's secret service gave an answer to {what} that cannot be read"
    ))
}

/// The attributes an item for `name` is kept and found by.
fn attributes(name: &str) -> Value {
    let keychain = Keychain::CONNECTIONS;
    let entry = |key: &str, value: &str| Value::entry(Value::str(key), Value::str(value));
    Value::Array(
        "{ss}".into(),
        vec![
            entry("service", keychain.service()),
            entry("account", &keychain.account(name)),
        ],
    )
}

/// A connection and the session opened on it.
struct Session {
    bus: Connection,
    path: String,
}

impl Session {
    fn open(address: &str, wait: Duration) -> Result<Session, Error> {
        let mut bus = Connection::open_within(address, wait)?;
        let input = vec![Value::str("plain"), Value::variant(Value::str(""))];
        let opened = bus.call(DESTINATION, SERVICE_PATH, SERVICE, "OpenSession", input)?;
        match opened.get(1) {
            Some(Value::Path(path)) => Ok(Session {
                path: path.clone(),
                bus,
            }),
            _ => Err(odd("OpenSession")),
        }
    }

    fn service(&mut self, member: &str, body: Vec<Value>) -> Result<Vec<Value>, Error> {
        self.bus
            .call(DESTINATION, SERVICE_PATH, SERVICE, member, body)
    }

    /// The items kept for `name`, unlocked. A locked one is unlocked when
    /// the service does that without asking the person; otherwise the
    /// key store is refused as locked.
    fn items(&mut self, name: &str) -> Result<Vec<String>, Error> {
        let found = self.service("SearchItems", vec![attributes(name)])?;
        let lists = (
            found.first().and_then(Value::texts),
            found.get(1).and_then(Value::texts),
        );
        let (Some(mut unlocked), Some(locked_items)) = lists else {
            return Err(odd("SearchItems"));
        };
        if !locked_items.is_empty() {
            let answer = self.service("Unlock", vec![Value::paths(&locked_items)])?;
            let opened = answer.first().and_then(Value::texts);
            match (opened, answer.get(1).and_then(Value::as_str)) {
                (Some(opened), Some(NONE)) => unlocked.extend(opened),
                (Some(_), Some(_prompt)) => return Err(locked()),
                _ => return Err(odd("Unlock")),
            }
        }
        Ok(unlocked)
    }

    fn get(&mut self, name: &str) -> Result<Option<Vec<u8>>, Error> {
        let items = self.items(name)?;
        if items.is_empty() {
            return Ok(None);
        }
        let input = vec![Value::paths(&items), Value::path(&self.path)];
        let mut answer = self.service("GetSecrets", input)?;
        let Some(Value::Array(_, secrets)) = answer.first_mut() else {
            return Err(odd("GetSecrets"));
        };
        // The first item found that has a secret, in the order found.
        for item in &items {
            for secret in secrets.iter_mut() {
                let Value::Entry(path, secret) = secret else {
                    continue;
                };
                if path.as_str() != Some(item) {
                    continue;
                }
                if let Value::Struct(parts) = &mut **secret {
                    if let Some(Value::Bytes(value)) = parts.get_mut(2) {
                        return Ok(Some(std::mem::take(&mut **value)));
                    }
                }
                return Err(odd("GetSecrets"));
            }
        }
        Ok(None)
    }

    fn set(&mut self, name: &str, value: &[u8]) -> Result<(), Error> {
        let alias = self.service("ReadAlias", vec![Value::str("default")])?;
        let collection = match alias.first().and_then(Value::as_str) {
            Some(NONE) => DEFAULT_COLLECTION.to_owned(),
            Some(path) => path.to_owned(),
            None => return Err(odd("ReadAlias")),
        };
        let label = format!("Isonomic: {name}");
        let property =
            |key: &str, value: Value| Value::entry(Value::str(key), Value::variant(value));
        let properties = Value::Array(
            "{sv}".into(),
            vec![
                property(LABEL, Value::Str(label)),
                property(ATTRIBUTES, attributes(name)),
            ],
        );
        let secret = Value::Struct(vec![
            Value::path(&self.path),
            Value::bytes(&[]),
            Value::Bytes(Zeroizing::new(value.to_vec())),
            Value::str(CONTENT_TYPE),
        ]);
        let input = vec![properties, secret, Value::Bool(true)];
        let created = self
            .bus
            .call(DESTINATION, &collection, COLLECTION, "CreateItem", input)?;
        match created.get(1).and_then(Value::as_str) {
            Some(NONE) => Ok(()),
            // The service wants to ask the person first.
            Some(_prompt) => Err(locked()),
            None => Err(odd("CreateItem")),
        }
    }

    fn delete(&mut self, name: &str) -> Result<(), Error> {
        for item in self.items(name)? {
            let deleted = self
                .bus
                .call(DESTINATION, &item, ITEM, "Delete", Vec::new());
            match deleted {
                // Gone between the search and the delete: as good.
                Err(Error::Reply { name, .. }) if name == NO_SUCH_OBJECT => {}
                Err(e) => return Err(e),
                Ok(answer) => match answer.first().and_then(Value::as_str) {
                    Some(NONE) => {}
                    Some(_prompt) => return Err(locked()),
                    None => return Err(odd("Delete")),
                },
            }
        }
        Ok(())
    }
}
