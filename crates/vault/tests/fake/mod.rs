// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A stand-in for the desktop's secret service: a socket in a temporary
//! folder that speaks the bus wire peer to peer. It answers the sign-in,
//! `Hello` and the secret service's methods over a list of items in
//! memory, and can be told to be locked, to answer an error, to drop the
//! connection or to send an oversized message.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use vault::dbus::message::METHOD_CALL;
use vault::dbus::{Message, Value};

pub const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
pub const DEFAULT_ALIAS: &str = "/org/freedesktop/secrets/aliases/default";
pub const PROMPT: &str = "/org/freedesktop/secrets/prompt/p1";

/// One kept item.
#[derive(Clone)]
pub struct Item {
    pub path: String,
    pub label: String,
    pub attributes: BTreeMap<String, String>,
    pub secret: Vec<u8>,
    pub content_type: String,
}

/// How the collection is locked.
#[derive(Clone, Copy, PartialEq)]
pub enum Lock {
    /// Unlocking needs the person: `Unlock` names a prompt.
    Prompt,
    /// `Unlock` opens it without asking.
    Opens,
}

/// What the stand-in keeps and how it is told to behave.
#[derive(Default)]
pub struct State {
    pub items: Vec<Item>,
    pub lock: Option<Lock>,
    /// Answer this method with this error name.
    pub fail: Option<(&'static str, &'static str)>,
    /// Close the connection instead of answering, this many times.
    pub drops: usize,
    /// Answer the next call with a message declared larger than the cap.
    pub oversize: bool,
    /// Answer `ReadAlias` with `/`: no default collection is named.
    pub no_alias: bool,
    /// Never answer this method: the service hangs on it.
    pub hang: Option<&'static str>,
    /// Take this long over this method before answering it.
    pub slow: Option<(&'static str, std::time::Duration)>,
    /// Connections accepted and sessions opened so far.
    pub connections: usize,
    pub sessions: usize,
    /// The methods called, and the collections items were created on.
    pub calls: Vec<String>,
    pub created_on: Vec<String>,
    next_item: usize,
}

pub struct Fake {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}

impl Fake {
    pub fn start() -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("bus");
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopped) = (Arc::clone(&state), Arc::clone(&stop));
        thread::spawn(move || {
            for stream in listener.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { break };
                let shared = Arc::clone(&shared);
                thread::spawn(move || serve(stream, shared));
            }
        });
        Fake {
            _dir: dir,
            socket,
            state,
            stop,
        }
    }

    /// The bus address of the stand-in.
    pub fn address(&self) -> String {
        format!("unix:path={}", self.socket.display())
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// How many times `member` was called.
    pub fn called(&self, member: &str) -> usize {
        self.state().calls.iter().filter(|c| *c == member).count()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        // Wake the listener so its thread ends.
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket);
    }
}

fn line(stream: &mut UnixStream) -> Option<String> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while !line.ends_with(b"\r\n") {
        stream.read_exact(&mut byte).ok()?;
        line.push(byte[0]);
    }
    Some(String::from_utf8_lossy(&line).trim_end().to_owned())
}

/// The sign-in: a zero byte, `AUTH EXTERNAL` and a user id in hex, then
/// `BEGIN`.
fn sign_in(stream: &mut UnixStream) -> Option<()> {
    let mut zero = [1u8; 1];
    stream.read_exact(&mut zero).ok()?;
    let auth = line(stream)?;
    let hex = auth.strip_prefix("AUTH EXTERNAL ")?;
    let digits = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok());
    let uid = digits.collect::<Option<Vec<u8>>>()?;
    if zero != [0] || uid.is_empty() || !uid.iter().all(u8::is_ascii_digit) {
        stream.write_all(b"REJECTED EXTERNAL\r\n").ok()?;
        return None;
    }
    stream.write_all(b"OK 0123456789abcdef\r\n").ok()?;
    (line(stream)? == "BEGIN").then_some(())
}

fn serve(mut stream: UnixStream, state: Arc<Mutex<State>>) {
    if sign_in(&mut stream).is_none() {
        return;
    }
    let number = {
        let mut state = state.lock().unwrap();
        state.connections += 1;
        state.connections
    };
    // The session opened on this connection, good on this one only.
    let mut session = None;
    let mut serial = 0;
    let mut send = |stream: &mut UnixStream, mut message: Message| {
        serial += 1;
        message.serial = serial;
        stream.write_all(&message.encode().unwrap()).is_ok()
    };
    while let Ok(call) = Message::read(&mut stream) {
        if call.kind != METHOD_CALL {
            continue;
        }
        let member = call.member.clone().unwrap_or_default();
        let mut state = state.lock().unwrap();
        state.calls.push(member.clone());
        if member == "Hello" {
            let name = Value::Str(format!(":1.{number}"));
            // A signal follows, as on a real bus: the client passes over it.
            let acquired = Message::signal(
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameAcquired",
                vec![name.clone()],
            );
            if !send(&mut stream, call.reply(vec![name])) || !send(&mut stream, acquired) {
                return;
            }
            continue;
        }
        if state.drops > 0 {
            state.drops -= 1;
            return;
        }
        if state.hang == Some(member.as_str()) {
            continue;
        }
        if let Some((_, time)) = state.slow.filter(|(slow, _)| *slow == member) {
            std::thread::sleep(time);
        }
        if state.oversize {
            state.oversize = false;
            // A header declaring a body of two mebibytes, and no more.
            let mut header = vec![b'l', 2, 0, 1];
            header.extend_from_slice(&(2u32 << 20).to_le_bytes());
            header.extend_from_slice(&[9, 0, 0, 0, 0, 0, 0, 0]);
            if stream.write_all(&header).is_err() {
                return;
            }
            continue;
        }
        let answer = match state.fail {
            Some((failing, name)) if failing == member => Err((name, "told to fail")),
            _ => answer(&mut state, &mut session, &call, &member),
        };
        let reply = match answer {
            Ok(body) => call.reply(body),
            Err((name, words)) => call.error(name, words),
        };
        if !send(&mut stream, reply) {
            return;
        }
    }
}

type Answer = Result<Vec<Value>, (&'static str, &'static str)>;

const BAD_ARGS: (&str, &str) = ("org.freedesktop.DBus.Error.InvalidArgs", "bad arguments");
const NO_OBJECT: (&str, &str) = (
    "org.freedesktop.Secret.Error.NoSuchObject",
    "no such object",
);
const NO_SESSION: (&str, &str) = ("org.freedesktop.Secret.Error.NoSession", "no such session");

fn none() -> Value {
    Value::path("/")
}

/// The string pairs of an `a{ss}`.
fn pairs(value: &Value) -> Option<BTreeMap<String, String>> {
    let entries = value.items()?.iter();
    let pair = |entry: &Value| match entry {
        Value::Entry(k, v) => Some((k.as_str()?.to_owned(), v.as_str()?.to_owned())),
        _ => None,
    };
    entries.map(pair).collect()
}

fn answer(state: &mut State, session: &mut Option<String>, call: &Message, member: &str) -> Answer {
    let path = call.path.as_deref().unwrap_or_default();
    let interface = call.interface.as_deref().unwrap_or_default();
    let body = call.body.as_slice();
    match (interface, member) {
        ("org.freedesktop.Secret.Service", "OpenSession") => {
            let [Value::Str(algorithm), Value::Variant(input)] = body else {
                return Err(BAD_ARGS);
            };
            if algorithm != "plain" || **input != Value::str("") {
                return Err(("org.freedesktop.DBus.Error.NotSupported", "plain only"));
            }
            state.sessions += 1;
            let opened = format!("/org/freedesktop/secrets/session/s{}", state.sessions);
            *session = Some(opened.clone());
            Ok(vec![Value::variant(Value::str("")), Value::Path(opened)])
        }
        ("org.freedesktop.Secret.Service", "SearchItems") => {
            let wanted = body.first().and_then(pairs).ok_or(BAD_ARGS)?;
            let found = state.items.iter().filter(|i| i.attributes == wanted);
            let found: Vec<String> = found.map(|i| i.path.clone()).collect();
            let nothing: [&str; 0] = [];
            Ok(match state.lock {
                None => vec![Value::paths(&found), Value::paths(&nothing)],
                Some(_) => vec![Value::paths(&nothing), Value::paths(&found)],
            })
        }
        ("org.freedesktop.Secret.Service", "Unlock") => {
            let asked = body.first().and_then(Value::texts).ok_or(BAD_ARGS)?;
            let nothing: [&str; 0] = [];
            Ok(match state.lock {
                Some(Lock::Prompt) => vec![Value::paths(&nothing), Value::path(PROMPT)],
                _ => {
                    state.lock = None;
                    vec![Value::paths(&asked), none()]
                }
            })
        }
        ("org.freedesktop.Secret.Service", "GetSecrets") => {
            let [items, Value::Path(asked)] = body else {
                return Err(BAD_ARGS);
            };
            if session.as_ref() != Some(asked) {
                return Err(NO_SESSION);
            }
            if state.lock.is_some() {
                return Err(("org.freedesktop.Secret.Error.IsLocked", "locked"));
            }
            let wanted = items.texts().ok_or(BAD_ARGS)?;
            let kept = state.items.iter().filter(|i| wanted.contains(&i.path));
            let secrets = kept.map(|item| {
                let secret = Value::Struct(vec![
                    Value::path(asked),
                    Value::bytes(&[]),
                    Value::bytes(&item.secret),
                    Value::str(&item.content_type),
                ]);
                Value::entry(Value::path(&item.path), secret)
            });
            Ok(vec![Value::Array("{o(oayays)}".into(), secrets.collect())])
        }
        ("org.freedesktop.Secret.Service", "ReadAlias") => match body {
            [Value::Str(alias)] if alias == "default" && !state.no_alias => {
                Ok(vec![Value::path(COLLECTION)])
            }
            _ => Ok(vec![none()]),
        },
        ("org.freedesktop.Secret.Collection", "CreateItem") => {
            if path != COLLECTION && path != DEFAULT_ALIAS {
                return Err(NO_OBJECT);
            }
            let [properties, Value::Struct(secret), Value::Bool(replace)] = body else {
                return Err(BAD_ARGS);
            };
            let [Value::Path(asked), Value::Bytes(_), Value::Bytes(value), Value::Str(content_type)] =
                secret.as_slice()
            else {
                return Err(BAD_ARGS);
            };
            if session.as_ref() != Some(asked) {
                return Err(NO_SESSION);
            }
            if state.lock == Some(Lock::Prompt) {
                return Ok(vec![none(), Value::path(PROMPT)]);
            }
            let (mut label, mut attributes) = (None, None);
            for property in properties.items().ok_or(BAD_ARGS)? {
                let Value::Entry(key, value) = property else {
                    return Err(BAD_ARGS);
                };
                let Value::Variant(value) = &**value else {
                    return Err(BAD_ARGS);
                };
                match key.as_str() {
                    Some("org.freedesktop.Secret.Item.Label") => {
                        label = value.as_str().map(str::to_owned);
                    }
                    Some("org.freedesktop.Secret.Item.Attributes") => attributes = pairs(value),
                    _ => return Err(BAD_ARGS),
                }
            }
            let (Some(label), Some(attributes)) = (label, attributes) else {
                return Err(BAD_ARGS);
            };
            if *replace {
                state.items.retain(|i| i.attributes != attributes);
            }
            state.next_item += 1;
            let item = format!("{COLLECTION}/i{}", state.next_item);
            state.created_on.push(path.to_owned());
            state.items.push(Item {
                path: item.clone(),
                label,
                attributes,
                secret: value.to_vec(),
                content_type: content_type.clone(),
            });
            Ok(vec![Value::Path(item), none()])
        }
        ("org.freedesktop.Secret.Item", "Delete") => {
            let before = state.items.len();
            state.items.retain(|i| i.path != path);
            if state.items.len() == before {
                return Err(NO_OBJECT);
            }
            Ok(vec![none()])
        }
        _ => Err(("org.freedesktop.DBus.Error.UnknownMethod", "no such method")),
    }
}
