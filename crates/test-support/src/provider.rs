// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A scripted remote model provider on a loopback port. Each path is
//! answered from a script, and every request is recorded. Besides whole
//! answers it can redirect, close a reply where the script ends, or go
//! quiet with the connection open: what a well-behaved provider never
//! does, and the engine must stand.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// A chat-format model list: `small`, and `vendor/large` with a window.
pub const CHAT_MODELS: &str = r#"{"object":"list","data":[{"id":"vendor/large","name":"Large","context_length":200000},{"id":"small"}]}"#;
/// The start of a chat-format reply: "Hel".
pub const CHAT_START: &str = "data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"}}]}\n\n";
/// The rest of it: "lo", the finish reason and the closing frame.
pub const CHAT_END: &str = "data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"}}]}\n\n\
data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";
/// A chat-format reply that calls the tool `lookup` with `{"q":"tea"}`.
pub const CHAT_TOOL_CALL: &str = "data: {\"id\":\"c2\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n\
data: {\"id\":\"c2\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"tea\\\"}\"}}]}}]}\n\n\
data: {\"id\":\"c2\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: [DONE]\n\n";
/// The start of a messages-format reply: "Hello", with no stop reason yet.
pub const MESSAGES_START: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"m-large\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n";

/// How one request is answered.
#[derive(Clone, Debug)]
pub enum Answer {
    /// A status and a body, sent whole. A body that starts with `{` is
    /// JSON; any other is an event stream.
    Whole(u16, String),
    /// A redirect with this status to this address.
    Redirect(u16, String),
    /// The start of an event stream, then the connection closes: a reply
    /// cut where the text ends.
    Cut(String),
    /// The start of an event stream, then nothing more, the connection
    /// left open until the provider is dropped.
    Quiet(String),
    /// Nothing at all, the connection left open.
    Silent,
}

/// One request the provider received: its first line and its headers, in
/// lowercase, and its body.
#[derive(Clone, Debug)]
pub struct Seen {
    pub line: String,
    pub headers: String,
    pub body: String,
}

#[derive(Default)]
struct State {
    routes: Mutex<Vec<(String, VecDeque<Answer>)>>,
    seen: Mutex<Vec<Seen>>,
    /// Connections left open on purpose.
    open: Mutex<Vec<TcpStream>>,
    /// Told each time one more is left open.
    left_open: Condvar,
    stopped: AtomicBool,
}

/// Handle to a running provider. Dropping it stops it and closes the
/// connections it left open.
pub struct ScriptedProvider {
    port: u16,
    state: Arc<State>,
}

impl ScriptedProvider {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let port = listener.local_addr().expect("the bound address").port();
        let state = Arc::new(State::default());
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
        Self { port, state }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The provider's base address, as a person would type it.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    /// Answer `path` (the query left out) with `answers`, in order; the
    /// last one answers every later request too. Any other path is 404.
    pub fn script(&self, path: &str, answers: &[Answer]) {
        assert!(!answers.is_empty(), "script at least one answer");
        let mut routes = self.state.routes.lock().expect("the routes");
        routes.retain(|r| r.0 != path);
        routes.push((path.to_string(), answers.iter().cloned().collect()));
    }

    /// Answer `path` with this status and body, every time.
    pub fn route(&self, path: &str, status: u16, body: &str) {
        self.script(path, &[Answer::Whole(status, body.to_string())]);
    }

    /// The requests whose first line starts with `method_and_path`.
    pub fn seen(&self, method_and_path: &str) -> Vec<Seen> {
        let wanted = method_and_path.to_lowercase();
        let seen = self.state.seen.lock().expect("the record");
        seen.iter()
            .filter(|s| s.line.starts_with(&wanted))
            .cloned()
            .collect()
    }

    /// Block until the `index`th connection is left open (counting from
    /// 0): its answer, if any, has been written.
    pub fn wait_open(&self, index: usize) {
        drop(self.left_open(index));
    }

    fn left_open(&self, index: usize) -> std::sync::MutexGuard<'_, Vec<TcpStream>> {
        let open = self.state.open.lock().expect("the connections");
        let (open, waited) = (self.state.left_open)
            .wait_timeout_while(open, crate::bound::BOUND, |open| open.len() <= index)
            .expect("the connections");
        assert!(
            !waited.timed_out(),
            "connection {index} was not left open within {:?}",
            crate::bound::BOUND
        );
        open
    }

    /// Block until the engine closes the `index`th connection left open
    /// (counting from 0, in the order they were left open).
    pub fn wait_closed(&self, index: usize) {
        let open = self.left_open(index);
        let mut stream = open[index].try_clone().expect("a second handle");
        drop(open);
        // The engine sends nothing more: a read ends only when it closes.
        // The read timeout only bounds a failing test.
        stream
            .set_read_timeout(Some(crate::bound::BOUND))
            .expect("a read timeout");
        let mut buf = [0u8; 256];
        loop {
            match stream.read(&mut buf) {
                Ok(n) if n > 0 => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    panic!(
                        "connection {index} was not closed within {:?}",
                        crate::bound::BOUND
                    )
                }
                _ => return,
            }
        }
    }

    /// How many requests arrived, whatever they asked for.
    pub fn requests(&self) -> usize {
        self.state.seen.lock().expect("the record").len()
    }
}

impl Drop for ScriptedProvider {
    fn drop(&mut self) {
        self.state.stopped.store(true, Ordering::SeqCst);
        for stream in self.state.open.lock().expect("the connections").drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        // Wake the accept loop so it sees the flag.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

const STREAM_HEAD: &str =
    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";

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
    let head = String::from_utf8_lossy(&request[..head_end]).to_lowercase();
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while request.len() - head_end < length {
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
            _ => break,
        }
    }
    let line = head.lines().next().unwrap_or_default().to_string();
    let target = line.split(' ').nth(1).unwrap_or_default();
    let path = target.split('?').next().unwrap_or_default().to_string();
    state.seen.lock().expect("the record").push(Seen {
        line,
        headers: head.trim_end().to_string(),
        body: String::from_utf8_lossy(&request[head_end..]).to_string(),
    });
    let answer = {
        let mut routes = state.routes.lock().expect("the routes");
        match routes.iter_mut().find(|r| r.0 == path) {
            Some((_, answers)) if answers.len() > 1 => answers.pop_front(),
            Some((_, answers)) => answers.front().cloned(),
            None => None,
        }
    };
    let not_found = || Answer::Whole(404, r#"{"error":{"message":"no such path"}}"#.to_string());
    let (text, keep) = match answer.unwrap_or_else(not_found) {
        Answer::Whole(status, body) => {
            let kind = match body.starts_with('{') {
                true => "application/json",
                false => "text/event-stream",
            };
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            (head + &body, false)
        }
        Answer::Redirect(status, location) => {
            let head = format!(
                "HTTP/1.1 {status} X\r\nlocation: {location}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
            (head, false)
        }
        // No length and no chunking: the body ends where the connection
        // closes.
        Answer::Cut(body) => (format!("{STREAM_HEAD}{body}"), false),
        Answer::Quiet(body) => (format!("{STREAM_HEAD}{body}"), true),
        Answer::Silent => (String::new(), true),
    };
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
    if keep {
        state.open.lock().expect("the connections").push(stream);
        state.left_open.notify_all();
    }
}
