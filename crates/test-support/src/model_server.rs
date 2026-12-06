// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A scripted model server: the model server's `/health` and its chat
//! event stream on a loopback port, where each chat request is answered
//! with the next scripted body and then the connection is closed. A test
//! scripts a reply that is cut off, or one with a damaged line, which a
//! well-behaved fake never sends.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The start of a reply.
pub const HELLO: &str =
    "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"},\"finish_reason\":null}]}\n\n";
/// The rest of it, with the finish reason and the end marker.
pub const WORLD_AND_FINISH: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\" world\"},\"finish_reason\":null}]}\n\n",
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);
/// A line that is not an event the server could have meant.
pub const DAMAGED: &str = "data: {\"choices\":[{\"delta\":\n\n";

struct State {
    replies: Mutex<Vec<String>>,
    chats: AtomicUsize,
    stopped: AtomicBool,
}

/// Handle to a running server. Dropping it stops the server.
pub struct ScriptedModelServer {
    port: u16,
    state: Arc<State>,
}

/// A model server's port with nobody answering yet: a connection made to
/// it waits, as on a model server that is still loading, until
/// [`Waiting::answer`].
pub struct Waiting {
    listener: TcpListener,
    port: u16,
}

impl Waiting {
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Start answering, the connections made so far first: the chat
    /// requests get `replies`, in order; the last one answers every later
    /// request too.
    pub fn answer(self, replies: &[&str]) -> ScriptedModelServer {
        assert!(!replies.is_empty(), "script at least one reply");
        let Self { listener, port } = self;
        let state = Arc::new(State {
            replies: Mutex::new(replies.iter().rev().map(|r| r.to_string()).collect()),
            chats: AtomicUsize::new(0),
            stopped: AtomicBool::new(false),
        });
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if shared.stopped.load(Ordering::SeqCst) {
                    return;
                }
                if let Ok(stream) = stream {
                    let state = Arc::clone(&shared);
                    std::thread::spawn(move || serve(stream, &state));
                }
            }
        });
        ScriptedModelServer { port, state }
    }
}

impl ScriptedModelServer {
    /// Answer the chat requests with `replies`, in order; the last one
    /// answers every later request too.
    pub fn start(replies: &[&str]) -> Self {
        Self::waiting().answer(replies)
    }

    /// Take a loopback port and answer nothing on it yet.
    pub fn waiting() -> Waiting {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let port = listener.local_addr().expect("the bound address").port();
        Waiting { listener, port }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// How many chat requests were answered so far.
    pub fn chats(&self) -> usize {
        self.state.chats.load(Ordering::SeqCst)
    }
}

impl Drop for ScriptedModelServer {
    fn drop(&mut self) {
        self.state.stopped.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees the flag.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn serve(mut stream: TcpStream, state: &State) {
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
            _ => return,
        }
    };
    let head = String::from_utf8_lossy(&request[..head_end]).to_string();
    let length = head
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while request.len() - head_end < length {
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
            _ => break,
        }
    }
    let line = head.lines().next().unwrap_or_default();
    let answer = if line.starts_with("GET /health") {
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string()
    } else if line.starts_with("POST /v1/chat/completions") {
        state.chats.fetch_add(1, Ordering::SeqCst);
        let body = {
            let mut replies = state.replies.lock().expect("the script");
            match replies.len() {
                1 => replies[0].clone(),
                _ => replies.pop().expect("a scripted reply"),
            }
        };
        // No length and no chunking: the body ends where the connection
        // closes, as a server that dies mid-reply leaves it.
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
        )
    } else {
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
    };
    let _ = stream.write_all(answer.as_bytes());
    let _ = stream.flush();
}
