// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The desktop's secret service on Linux, reached over the session bus:
//! each secret is an item in the default collection, found by the same
//! service and account names the Mac keychain uses, so a secret kept
//! lasts across restarts.
//!
//! One connection, on a thread of its own, one call at a time. A lost
//! connection is opened again once. A caller waits a bounded time in all
//! ([`Waits`]), whatever the service does; a service that stops answering
//! is left alone for a while, and calls meanwhile fail at once. A locked
//! key store is refused in plain words: unlocking it is the person's to
//! do, in the desktop, and no prompt is run from here. A secret's value is never part of an error.

use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{mpsc, Arc, Mutex};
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

/// How long the secret service is waited for, in all: the time a call
/// takes however many reads and writes it makes, and also each one's own
/// limit. Calls are made on a thread of the service's own, one at a time,
/// so a service that hangs (even one that never takes the connection)
/// costs a caller at most `call` for its turn and `call` once it has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waits {
    /// Opening it at the engine's start.
    pub open: Duration,
    /// One call, with opening it again when that is needed; and, apart
    /// from that, the wait for the calls before it.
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

/// What the service's thread is given to do.
type Job = Box<dyn FnOnce(&mut Worker) + Send>;

/// Where a call is: waiting its turn, started, or given up on before it.
const WAITING: u8 = 0;
const STARTED: u8 = 1;
const GIVEN_UP: u8 = 2;

/// What the service's thread tells a call's caller.
enum Said<T> {
    Started,
    Answer(Result<T, Error>),
}

/// The service's thread: the one connection, one call at a time.
struct Worker {
    address: String,
    wait: Duration,
    session: Option<Session>,
}

impl Worker {
    /// Run `op` on the session, opening one when there is none. When the
    /// connection turns out to be lost, open another and run `op` once
    /// more.
    fn with<T>(&mut self, op: &dyn Fn(&mut Session) -> Result<T, Error>) -> Result<T, Error> {
        let mut again = true;
        loop {
            let result = match self.session.take() {
                Some(open) => Ok(open),
                None => Session::open(&self.address, self.wait),
            }
            .and_then(|mut open| {
                let result = op(&mut open);
                // A connection that failed mid-call is not used again.
                if !open.bus.is_broken() {
                    self.session = Some(open);
                }
                result
            });
            match result {
                Err(Error::Lost(_)) if again => again = false,
                other => return other,
            }
        }
    }
}

/// The desktop's secret service at one bus address.
pub struct SecretService {
    address: String,
    /// The service and account names secrets are kept under.
    keychain: Keychain,
    waits: Waits,
    jobs: Mutex<mpsc::Sender<Job>>,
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

fn no_answer() -> Error {
    Error::Failed(NO_ANSWER.into())
}

fn gone() -> String {
    "the desktop's secret service's connection has stopped".into()
}

impl SecretService {
    /// The secret service on the bus at `address`, once it has answered
    /// `OpenSession`.
    pub fn open(address: &str) -> Result<SecretService, String> {
        Self::open_with(address, Waits::default())
    }

    /// [`SecretService::open`], waiting as long as `waits` says.
    pub fn open_with(address: &str, waits: Waits) -> Result<SecretService, String> {
        Self::open_under(address, Keychain::CONNECTIONS, waits)
    }

    /// The secret service at `address`, keeping secrets under `keychain`'s
    /// service and account names rather than the connections' (the ID's
    /// keys and seed are under [`Keychain::IDENTITY`], as on a Mac).
    pub fn open_under(
        address: &str,
        keychain: Keychain,
        waits: Waits,
    ) -> Result<SecretService, String> {
        let (jobs, queue) = mpsc::channel::<Job>();
        let (opened, open) = mpsc::sync_channel::<Result<(), Error>>(1);
        let mut worker = Worker {
            address: address.to_owned(),
            wait: waits.call,
            session: None,
        };
        std::thread::Builder::new()
            .name("secret-service".into())
            .spawn(move || {
                let first = Session::open(&worker.address, waits.open).and_then(|mut s| {
                    s.bus.set_wait(worker.wait)?;
                    Ok(s)
                });
                let first = first.map(|session| worker.session = Some(session));
                let ok = first.is_ok();
                let _ = opened.send(first);
                if !ok {
                    return;
                }
                // The thread ends once the service is dropped.
                while let Ok(job) = queue.recv() {
                    job(&mut worker);
                }
            })
            .map_err(|e| e.to_string())?;
        match open.recv_timeout(waits.open) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(words(e)),
            Err(RecvTimeoutError::Timeout) => return Err(words(no_answer())),
            Err(RecvTimeoutError::Disconnected) => return Err(gone()),
        }
        Ok(SecretService {
            address: address.to_owned(),
            keychain,
            waits,
            jobs: Mutex::new(jobs),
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

    /// Run `op` on the service's thread and wait for it: at most
    /// [`Waits::call`] for its turn, and as long again for its answer. A
    /// call given up on before its turn is never started, and says
    /// nothing about the service; one given up on after it started may
    /// still be carried out.
    fn with<T: Send + 'static>(
        &self,
        op: impl Fn(&mut Session) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, String> {
        if self.quiet() {
            return Err(NOT_ANSWERING.into());
        }
        let turn = Arc::new(AtomicU8::new(WAITING));
        // Room for both messages: the thread never waits for the caller.
        let (say, said) = mpsc::sync_channel(2);
        let mine = Arc::clone(&turn);
        let job: Job = Box::new(move |worker: &mut Worker| {
            if move_on(&mine, STARTED) {
                let _ = say.send(Said::Started);
                let _ = say.send(Said::Answer(worker.with(&op)));
            }
        });
        let sent = self
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .send(job);
        sent.map_err(|_| gone())?;
        let mut heard = said.recv_timeout(self.waits.call);
        if matches!(heard, Err(RecvTimeoutError::Timeout)) {
            if move_on(&turn, GIVEN_UP) {
                return Err(NOT_ANSWERING.into());
            }
            // It started just now, and has said so.
            heard = said.recv().map_err(|_| RecvTimeoutError::Disconnected);
        }
        if let Ok(Said::Started) = heard {
            heard = said.recv_timeout(self.waits.call);
        }
        let result = match heard {
            Ok(Said::Answer(result)) => result,
            Ok(Said::Started) | Err(RecvTimeoutError::Timeout) => Err(no_answer()),
            Err(RecvTimeoutError::Disconnected) => return Err(gone()),
        };
        match result {
            Err(Error::Failed(e)) if e == NO_ANSWER => {
                self.leave_alone();
                Err(words(Error::Failed(e)))
            }
            other => other.map_err(words),
        }
    }
}

/// Move a call that is waiting its turn on to `to`; whether it was.
fn move_on(turn: &AtomicU8, to: u8) -> bool {
    turn.compare_exchange(WAITING, to, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
}

impl Vault for SecretService {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let (kc, name) = (self.keychain, name.to_owned());
        // Cleared when dropped: an answer nobody waits for any more is.
        let value = self.with(move |session| session.get(kc, &name))?;
        Ok(value.map(|mut value| std::mem::take(&mut *value)))
    }

    fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
        let (name, value) = (name.to_owned(), Zeroizing::new(value.to_vec()));
        let kc = self.keychain;
        self.with(move |session| session.set(kc, &name, &value))
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        let (kc, name) = (self.keychain, name.to_owned());
        self.with(move |session| session.delete(kc, &name))
    }

    fn put_once(&self, name: &str, value: &[u8]) -> Result<(), String> {
        let (name, value) = (name.to_owned(), Zeroizing::new(value.to_vec()));
        let kc = self.keychain;
        // One call for the look and the put.
        self.with(move |session| {
            if !session.items(kc, &name)?.is_empty() {
                return Err(Error::Failed(names::already_kept(&name)));
            }
            session.set(kc, &name, &value)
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

/// The attributes an item for `name` under `keychain` is kept and found by.
fn attributes(keychain: Keychain, name: &str) -> Value {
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
    fn items(&mut self, kc: Keychain, name: &str) -> Result<Vec<String>, Error> {
        let found = self.service("SearchItems", vec![attributes(kc, name)])?;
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

    fn get(&mut self, kc: Keychain, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        let items = self.items(kc, name)?;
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
                        return Ok(Some(std::mem::take(value)));
                    }
                }
                return Err(odd("GetSecrets"));
            }
        }
        Ok(None)
    }

    fn set(&mut self, kc: Keychain, name: &str, value: &[u8]) -> Result<(), Error> {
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
                property(ATTRIBUTES, attributes(kc, name)),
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

    fn delete(&mut self, kc: Keychain, name: &str) -> Result<(), Error> {
        for item in self.items(kc, name)? {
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
