// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A local tool server: a command the engine starts, spoken to with one
//! JSON-RPC message a line on its standard input and output. The child gets
//! the allow-listed environment it is given and nothing of the engine's
//! own, and runs confined to its [`Profile`]: a private home folder to
//! write, little else to read. Its standard error is dropped: a server
//! may print secrets there.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::inbox::{route, Inbox};
use crate::rpc::{id_of, is_response, BoxFuture, Failure, Transport};
use crate::sandbox::{self, Profile};

/// How long a request waits for its answer.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

/// The longest line a server may send: the most an answer over HTTP may
/// be. A server that sends a longer one is stopped.
pub const MAX_LINE: usize = crate::http::MAX_BODY;

/// The requests waiting on an answer; `None` once the server is gone, so
/// no request made after that waits.
type Pending = Arc<Mutex<Option<HashMap<String, oneshot::Sender<Value>>>>>;
type Stdin = Arc<Input>;

/// The server's standard input, and whether the server is being closed. A
/// write stuck on a full pipe (a helper that left the group may still hold
/// its other end, never reading) gives up once `closed` is set, so neither
/// it nor `close` waits forever.
struct Input {
    pipe: tokio::sync::Mutex<Option<ChildStdin>>,
    closed: watch::Sender<bool>,
}

const STOPPED: &str = "The tool server stopped.";

fn stopped() -> Failure {
    Failure::failed(STOPPED)
}

/// The server's process group: it and whatever it started, as one.
#[derive(Clone, Copy)]
struct Group(Option<u32>);

impl Group {
    /// Stop every process in the group at once. The group is the server's
    /// own (it leads it), so a launcher that forks the real server leaves
    /// nothing running.
    fn kill(self) {
        #[cfg(unix)]
        if let Some(pid) = self.0 {
            // SAFETY: a plain system call on a group the server leads.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
    }
}

pub struct StdioServer {
    child: tokio::sync::Mutex<Option<Child>>,
    group: Group,
    stdin: Stdin,
    pending: Pending,
    /// Where the server's own messages go ([`Transport::attach`]).
    inbox: Arc<Mutex<Option<Inbox>>>,
    reader: JoinHandle<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// One line read, at most `max` bytes before its newline.
enum Line {
    Read,
    End,
    TooLong,
}

async fn read_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
    max: usize,
) -> Line {
    line.clear();
    loop {
        let available = match reader.fill_buf().await {
            Ok(available) => available,
            Err(_) => return Line::End,
        };
        if available.is_empty() {
            return if line.is_empty() {
                Line::End
            } else {
                Line::Read
            };
        }
        let (taken, done) = match available.iter().position(|&b| b == b'\n') {
            Some(at) => (at, true),
            None => (available.len(), false),
        };
        if line.len() + taken > max {
            return Line::TooLong;
        }
        line.extend_from_slice(&available[..taken]);
        reader.consume(taken + usize::from(done));
        if done {
            return Line::Read;
        }
    }
}

impl StdioServer {
    /// Start `command` with `args`, in an environment of `env` only, as
    /// the leader of a process group of its own, confined to `profile`:
    /// its home, its folder for temporary files and where it starts are
    /// the profile's private home, whatever `env` says. Not started where
    /// this computer cannot confine it.
    pub fn start(
        command: &str,
        args: &[String],
        env: &[(String, String)],
        profile: &Profile,
    ) -> Result<Self, Failure> {
        let mut command_line = sandbox::command(profile, command, args, env)?;
        command_line
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .env("HOME", &profile.home)
            .env("TMPDIR", &profile.home)
            .current_dir(&profile.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        command_line.process_group(0);
        let mut child = command_line.spawn().map_err(|e| {
            Failure::failed(format!("The tool server {command} did not start: {e}"))
        })?;
        let group = Group(child.id());
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stdin: Stdin = Arc::new(Input {
            pipe: tokio::sync::Mutex::new(Some(stdin)),
            closed: watch::channel(false).0,
        });
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (reader_pending, reader_stdin) = (Arc::clone(&pending), Arc::clone(&stdin));
        let inbox: Arc<Mutex<Option<Inbox>>> = Arc::default();
        let reader_inbox = Arc::clone(&inbox);
        let reader = tokio::spawn(async move {
            let mut stdout = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                match read_line(&mut stdout, &mut line, MAX_LINE).await {
                    Line::Read => {}
                    Line::End => break,
                    Line::TooLong => {
                        capsule_core::log::line(&format!(
                            "connections: a local tool server sent a line over {MAX_LINE} bytes; stopped"
                        ));
                        group.kill();
                        break;
                    }
                }
                let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                if is_response(&message) {
                    let waiter =
                        id_of(&message).and_then(|id| lock(&reader_pending).as_mut()?.remove(&id));
                    if let Some(waiter) = waiter {
                        let _ = waiter.send(message);
                    }
                } else if let Some(answer) = route(lock(&reader_inbox).as_ref(), &message) {
                    // Answered when ready, so the reader goes on while a
                    // question waits on the person.
                    let stdin = Arc::clone(&reader_stdin);
                    tokio::spawn(async move {
                        let answer = answer.await;
                        let _ = write_line(&stdin, &answer).await;
                    });
                }
            }
            // The server is gone: every waiter learns so, then the
            // connection.
            lock(&reader_pending).take();
            if let Some(inbox) = lock(&reader_inbox).as_ref() {
                inbox.ended(STOPPED);
            }
        });
        Ok(Self {
            child: tokio::sync::Mutex::new(Some(child)),
            group,
            stdin,
            pending,
            inbox,
            reader,
        })
    }
}

impl Drop for StdioServer {
    /// A server let go of without `close` leaves nothing running either.
    fn drop(&mut self) {
        self.reader.abort();
        if let Ok(child) = self.child.try_lock() {
            if child.is_some() {
                self.group.kill();
            }
        }
    }
}

/// The input, held by one write. Dropped once the server is closed (the
/// write gave up, or was itself dropped mid-write), it closes the input:
/// `close` could not take it while it was held.
struct Held<'a> {
    pipe: tokio::sync::MutexGuard<'a, Option<ChildStdin>>,
    closed: &'a watch::Sender<bool>,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if *self.closed.borrow() {
            self.pipe.take();
        }
    }
}

async fn write_line(input: &Input, message: &Value) -> Result<(), Failure> {
    let mut line = serde_json::to_vec(message).map_err(|e| Failure::failed(e.to_string()))?;
    line.push(b'\n');
    let mut closed = input.closed.subscribe();
    // A close comes first: a write started after it never reaches the pipe.
    let pipe = tokio::select! {
        biased;
        _ = closed.wait_for(|c| *c) => return Err(stopped()),
        pipe = input.pipe.lock() => pipe,
    };
    let mut held = Held {
        pipe,
        closed: &input.closed,
    };
    let stdin = held.pipe.as_mut().ok_or_else(stopped)?;
    let written = async {
        stdin.write_all(&line).await?;
        stdin.flush().await
    };
    tokio::select! {
        biased;
        _ = closed.wait_for(|c| *c) => Err(stopped()),
        written = written => written.map_err(|_| stopped()),
    }
}

impl Transport for StdioServer {
    fn attach(&self, inbox: Inbox) {
        *lock(&self.inbox) = Some(inbox);
    }

    fn request(&self, message: Value) -> BoxFuture<'_, Result<Value, Failure>> {
        Box::pin(async move {
            let id = id_of(&message).ok_or_else(|| Failure::failed("a request without an id"))?;
            let (tx, rx) = oneshot::channel();
            match lock(&self.pending).as_mut() {
                Some(pending) => pending.insert(id.clone(), tx),
                None => return Err(stopped()),
            };
            if let Err(e) = write_line(&self.stdin, &message).await {
                lock(&self.pending).as_mut().map(|p| p.remove(&id));
                return Err(e);
            }
            let mut rx = rx;
            loop {
                return match tokio::time::timeout(ANSWER_TIMEOUT, &mut rx).await {
                    Ok(Ok(response)) => Ok(response),
                    Ok(Err(_)) => Err(stopped()),
                    // The server asked the person something, and the
                    // answer it waits on is not given yet: wait on.
                    Err(_) if lock(&self.inbox).as_ref().is_some_and(Inbox::asking) => continue,
                    Err(_) => {
                        lock(&self.pending).as_mut().map(|p| p.remove(&id));
                        Err(Failure::failed("The tool server did not answer in time."))
                    }
                };
            }
        })
    }

    fn notify(&self, message: Value) -> BoxFuture<'_, Result<(), Failure>> {
        Box::pin(async move { write_line(&self.stdin, &message).await })
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            // Every write told to give up, the reader's own answer to the
            // server included, then its output no longer read and every
            // waiting request failed, before anything else.
            self.stdin.closed.send_replace(true);
            self.reader.abort();
            lock(&self.pending).take();
            if let Some(mut child) = self.child.lock().await.take() {
                // The whole group, then the leader reaped.
                self.group.kill();
                let _ = child.kill().await;
            }
            // Its input closed; a write that holds it closes it itself.
            if let Ok(mut pipe) = self.stdin.pipe.try_lock() {
                pipe.take();
            }
        })
    }
}
