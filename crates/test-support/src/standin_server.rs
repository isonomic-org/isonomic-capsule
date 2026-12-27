// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A stand-in for the bundled model server, as a program the engine runs in
//! its place (`model-server-standin`, placed by `cargo xtask
//! model-server-standin`). It speaks the part of the server's interface the
//! engine uses: `--version`, `--host` and `--port`, the per-launch API key
//! in `LLAMA_API_KEY`, `GET /health` and `POST /v1/chat/completions` as an
//! event stream. Every other argument is accepted and ignored.
//!
//! The reply is scripted in [`SCRIPT_FILE`] beside the program, since the
//! engine gives a model server no variables of its own:
//!
//! ```json
//! {"reply": "One, two, three.", "reasoning": "Counting.", "hold_after": 1}
//! ```
//!
//! - `reply` is streamed one word at a time (a word keeps its trailing
//!   space); without the file the reply is `Hello world`.
//! - `reasoning`, when given, comes first, in the reasoning field.
//! - `hold_after`: the first chat request that is not a continuation sends
//!   that many words, then sends nothing more until the client closes the
//!   connection (a stopped turn). Later requests are never held.
//! - A request whose last message is the assistant's (a stopped reply being
//!   continued) gets the rest of `reply` after that text, or all of it when
//!   the reply does not start with it.
//!
//! Each chat request's body is appended, one line each, to
//! [`REQUESTS_FILE`] beside the program, so a test can see what the engine
//! asked for.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The script, beside the program.
pub const SCRIPT_FILE: &str = "standin-reply.json";
/// The chat requests received, one JSON body per line, beside the program.
pub const REQUESTS_FILE: &str = "standin-requests.jsonl";
/// The reply without a script.
pub const DEFAULT_REPLY: &str = "Hello world";
/// What `--version` prints, in the server's own format.
pub const VERSION: &str = "version: 1 (build 1, commit standin)";
/// The variable the engine passes the per-launch API key in.
pub const API_KEY_ENV: &str = "LLAMA_API_KEY";

/// The scripted reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub reply: String,
    pub reasoning: Option<String>,
    pub hold_after: Option<usize>,
}

impl Script {
    /// The script in `dir`, or the default reply when there is none. A
    /// script that cannot be read is an error: a test meant something.
    pub fn read(dir: &Path) -> Result<Self, String> {
        let path = dir.join(SCRIPT_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    reply: DEFAULT_REPLY.into(),
                    reasoning: None,
                    hold_after: None,
                })
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let reply = value["reply"]
            .as_str()
            .ok_or_else(|| format!("{}: no \"reply\" text", path.display()))?;
        Ok(Self {
            reply: reply.into(),
            reasoning: value["reasoning"].as_str().map(str::to_string),
            hold_after: value["hold_after"].as_u64().map(|n| n as usize),
        })
    }
}

/// The command line the server needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Args {
    Version,
    Serve { host: String, port: u16 },
}

/// Read the command line (without the program name).
pub fn parse_args(args: &[String]) -> Result<Args, String> {
    if args.iter().any(|a| a == "--version") {
        return Ok(Args::Version);
    }
    let value = |name: &str| {
        let at = args.iter().position(|a| a == name)?;
        args.get(at + 1).cloned()
    };
    let host = value("--host").unwrap_or_else(|| "127.0.0.1".into());
    let port = value("--port")
        .ok_or("--port is required")?
        .parse::<u16>()
        .map_err(|e| format!("--port: {e}"))?;
    Ok(Args::Serve { host, port })
}

struct State {
    script: Script,
    key: Option<String>,
    held_once: AtomicBool,
    requests: Option<PathBuf>,
    log: Mutex<()>,
}

/// Serve on `listener` until the process ends. Each connection gets its own
/// thread; a held stream waits on its own socket only. First it says where
/// it listens, in llama-server's words: the model worker counts a start
/// only once it reads that line with the address it gave.
pub fn serve(listener: TcpListener, script: Script, key: Option<String>, dir: Option<PathBuf>) {
    if let Ok(addr) = listener.local_addr() {
        eprintln!("main: server is listening on http://{addr}");
    }
    let state = Arc::new(State {
        script,
        key: key.filter(|k| !k.is_empty()),
        held_once: AtomicBool::new(false),
        requests: dir.map(|d| d.join(REQUESTS_FILE)),
        log: Mutex::new(()),
    });
    for sock in listener.incoming().flatten() {
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            let _ = answer(sock, &state);
        });
    }
}

/// The words of `text`, each with its trailing spaces.
pub fn words(text: &str) -> Vec<&str> {
    text.split_inclusive(' ').collect()
}

/// What is left of `reply` after `kept`, the text already given.
pub fn rest_after<'a>(reply: &'a str, kept: &str) -> &'a str {
    reply.strip_prefix(kept).unwrap_or(reply)
}

fn answer(sock: TcpStream, state: &State) -> std::io::Result<()> {
    let mut reader = BufReader::new(sock.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let request = line
        .rsplit_once(' ')
        .map_or("", |(left, _)| left)
        .to_string();
    let mut length = 0usize;
    let mut authorization = None;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim().to_string();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.parse().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("authorization") {
                authorization = Some(value);
            }
        }
    }
    let mut body = vec![0u8; length.min(64 << 20)];
    reader.read_exact(&mut body)?;
    let mut sock = sock;
    if let Some(key) = &state.key {
        let allowed = authorization.as_deref() == Some(&format!("Bearer {key}"));
        if request.contains(" /v1/") && !allowed {
            let body = r#"{"error":{"code":401,"message":"Invalid API Key"}}"#;
            return respond(&mut sock, "401 Unauthorized", body);
        }
    }
    match request.as_str() {
        "GET /health" => respond(&mut sock, "200 OK", r#"{"status":"ok"}"#),
        "POST /v1/chat/completions" => chat(sock, reader, state, &body),
        _ => respond(&mut sock, "404 Not Found", ""),
    }
}

fn respond(sock: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    write!(
        sock,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

fn event(delta: serde_json::Value, finish: Option<&str>) -> String {
    let chunk = serde_json::json!({
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
    });
    format!("data: {chunk}\n\n")
}

fn chat(
    mut sock: TcpStream,
    mut reader: BufReader<TcpStream>,
    state: &State,
    body: &[u8],
) -> std::io::Result<()> {
    if let Some(path) = &state.requests {
        let _guard = state.log.lock();
        let line = String::from_utf8_lossy(body).replace('\n', " ");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(file, "{line}")?;
    }
    let request: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let last = request["messages"].as_array().and_then(|m| m.last());
    let kept = last
        .filter(|m| m["role"] == "assistant")
        .map(|m| m["content"].as_str().unwrap_or_default());
    let script = &state.script;
    let text = match kept {
        Some(kept) => rest_after(&script.reply, kept),
        None => &script.reply,
    };
    let hold = match (kept, script.hold_after) {
        (None, Some(n)) if !state.held_once.swap(true, Ordering::SeqCst) => Some(n),
        _ => None,
    };
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    sock.write_all(head.as_bytes())?;
    if let Some(reasoning) = script.reasoning.as_deref().filter(|_| kept.is_none()) {
        sock.write_all(
            event(serde_json::json!({"reasoning_content": reasoning}), None).as_bytes(),
        )?;
    }
    for (sent, word) in words(text).into_iter().enumerate() {
        if hold == Some(sent) {
            sock.flush()?;
            eprintln!("standin: holding the reply after {sent} word(s)");
            // Nothing more until the client closes: a stopped turn.
            let mut rest = Vec::new();
            let _ = reader.read_to_end(&mut rest);
            eprintln!("standin: the client closed a held reply");
            return Ok(());
        }
        sock.write_all(event(serde_json::json!({"content": word}), None).as_bytes())?;
        sock.flush()?;
    }
    sock.write_all(event(serde_json::json!({}), Some("stop")).as_bytes())?;
    sock.write_all(b"data: [DONE]\n\n")?;
    sock.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_keep_their_spaces_and_the_rest_follows_what_was_kept() {
        assert_eq!(words("One, two, three."), ["One, ", "two, ", "three."]);
        assert_eq!(rest_after("One, two, three.", "One, "), "two, three.");
        assert_eq!(rest_after("One, two.", "Something else"), "One, two.");
    }

    #[test]
    fn the_command_line_is_read_as_the_engine_writes_it() {
        let args = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(parse_args(&args("--version")), Ok(Args::Version));
        assert_eq!(
            parse_args(&args("--host 127.0.0.1 --port 4100 -m /m.gguf -c 16384")),
            Ok(Args::Serve {
                host: "127.0.0.1".into(),
                port: 4100
            })
        );
        assert!(parse_args(&args("-m /m.gguf")).is_err());
    }

    #[test]
    fn a_script_is_read_and_its_absence_is_the_default_reply() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Script::read(dir.path()).unwrap().reply, DEFAULT_REPLY);
        std::fs::write(
            dir.path().join(SCRIPT_FILE),
            r#"{"reply":"A b","reasoning":"r","hold_after":1}"#,
        )
        .unwrap();
        let script = Script::read(dir.path()).unwrap();
        assert_eq!(
            script,
            Script {
                reply: "A b".into(),
                reasoning: Some("r".into()),
                hold_after: Some(1)
            }
        );
        std::fs::write(dir.path().join(SCRIPT_FILE), "{}").unwrap();
        assert!(Script::read(dir.path()).is_err());
    }
}
