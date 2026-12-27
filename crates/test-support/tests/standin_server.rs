// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The stand-in model server program, run as the engine runs it: a copy of
//! the program with its script beside it, a port on the command line and
//! an API key in its environment. Nothing here waits on a timer: each step
//! waits for the server's own words on its standard error or for its reply.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStderr, Command, Stdio};

use test_support::standin_server::{REQUESTS_FILE, SCRIPT_FILE, VERSION};

const KEY: &str = "per-launch-key";

struct Server {
    child: Child,
    stderr: BufReader<ChildStderr>,
    addr: String,
    _dir: tempfile::TempDir,
    dir: std::path::PathBuf,
}

impl Server {
    fn start(script: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("llama-server");
        test_support::copy_executable(
            Path::new(env!("CARGO_BIN_EXE_model-server-standin")),
            &program,
        );
        if let Some(script) = script {
            std::fs::write(dir.path().join(SCRIPT_FILE), script).unwrap();
        }
        let mut child = Command::new(&program)
            .args(["--host", "127.0.0.1", "--port", "0", "-m", "/models/m.gguf"])
            .args(["-c", "16384", "-np", "2", "--jinja"])
            .env_clear()
            .env("LLAMA_API_KEY", KEY)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let line = next_line(&mut stderr);
        let addr = line
            .strip_prefix("main: server is listening on http://")
            .unwrap_or_else(|| panic!("unexpected first line: {line}"))
            .to_string();
        Self {
            child,
            stderr,
            addr,
            dir: dir.path().to_path_buf(),
            _dir: dir,
        }
    }

    fn send(&self, method: &str, path: &str, body: &str, key: Option<&str>) -> TcpStream {
        let mut sock = TcpStream::connect(&self.addr).unwrap();
        let auth = key.map_or(String::new(), |k| format!("Authorization: Bearer {k}\r\n"));
        write!(
            sock,
            "{method} {path} HTTP/1.1\r\nHost: x\r\n{auth}Content-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        sock
    }

    fn whole(&self, method: &str, path: &str, body: &str, key: Option<&str>) -> String {
        let mut text = String::new();
        self.send(method, path, body, key)
            .read_to_string(&mut text)
            .unwrap();
        text
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn next_line(stderr: &mut BufReader<ChildStderr>) -> String {
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    line.trim_end().to_string()
}

/// The text of each content delta in an event stream, in order.
fn contents(stream: &str) -> Vec<String> {
    stream
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter(|d| *d != "[DONE]")
        .filter_map(|d| {
            let v: serde_json::Value = serde_json::from_str(d).unwrap();
            v["choices"][0]["delta"]["content"]
                .as_str()
                .map(str::to_string)
        })
        .collect()
}

fn chat(messages: serde_json::Value) -> String {
    serde_json::json!({"model": "m", "stream": true, "messages": messages}).to_string()
}

#[test]
fn it_prints_a_version_the_engine_reads() {
    let output = Command::new(env!("CARGO_BIN_EXE_model-server-standin"))
        .arg("--version")
        .env_clear()
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), VERSION);
}

#[test]
fn it_streams_the_scripted_reply_behind_its_key() {
    let server = Server::start(Some(
        r#"{"reply":"One, two, three.","reasoning":"Counting."}"#,
    ));
    let health = server.whole("GET", "/health", "", None);
    assert!(health.starts_with("HTTP/1.1 200 OK"), "{health}");

    let body = chat(serde_json::json!([{"role": "user", "content": "Count"}]));
    let refused = server.whole("POST", "/v1/chat/completions", &body, None);
    assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
    let wrong = server.whole("POST", "/v1/chat/completions", &body, Some("other"));
    assert!(wrong.starts_with("HTTP/1.1 401"), "{wrong}");

    let stream = server.whole("POST", "/v1/chat/completions", &body, Some(KEY));
    assert!(stream.contains("text/event-stream"), "{stream}");
    assert!(stream.contains(r#""reasoning_content":"Counting.""#));
    assert_eq!(contents(&stream), ["One, ", "two, ", "three."]);
    assert!(stream.contains(r#""finish_reason":"stop""#));
    assert!(stream.trim_end().ends_with("data: [DONE]"));
    // What the engine asked for is kept for the test.
    let requests = std::fs::read_to_string(server.dir.join(REQUESTS_FILE)).unwrap();
    assert_eq!(requests.lines().count(), 1);
    assert!(requests.contains("\"Count\""));
}

#[test]
fn a_held_reply_ends_when_the_client_stops_and_continues_from_what_was_kept() {
    let mut server = Server::start(Some(r#"{"reply":"One, two, three.","hold_after":1}"#));
    let body = chat(serde_json::json!([{"role": "user", "content": "Count"}]));
    let mut held = server.send("POST", "/v1/chat/completions", &body, Some(KEY));
    // The first word comes, then nothing until the client closes.
    assert_eq!(
        next_line(&mut server.stderr),
        "standin: holding the reply after 1 word(s)"
    );
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    while !String::from_utf8_lossy(&seen).contains("One, ") {
        let n = held.read(&mut chunk).unwrap();
        assert!(n > 0, "the stream ended before its first word");
        seen.extend_from_slice(&chunk[..n]);
    }
    assert!(!String::from_utf8_lossy(&seen).contains("[DONE]"));
    drop(held);
    assert_eq!(
        next_line(&mut server.stderr),
        "standin: the client closed a held reply"
    );

    // Continue: the reply so far is the last, assistant, message.
    let body = chat(serde_json::json!([
        {"role": "user", "content": "Count"},
        {"role": "assistant", "content": "One, "}
    ]));
    let stream = server.whole("POST", "/v1/chat/completions", &body, Some(KEY));
    assert_eq!(contents(&stream), ["two, ", "three."]);
    assert!(stream.trim_end().ends_with("data: [DONE]"));

    // A fresh request after the first is never held.
    let body = chat(serde_json::json!([{"role": "user", "content": "Again"}]));
    let stream = server.whole("POST", "/v1/chat/completions", &body, Some(KEY));
    assert_eq!(contents(&stream), ["One, ", "two, ", "three."]);
}

#[test]
fn a_script_it_cannot_read_stops_it_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("llama-server");
    test_support::copy_executable(
        Path::new(env!("CARGO_BIN_EXE_model-server-standin")),
        &program,
    );
    std::fs::write(dir.path().join(SCRIPT_FILE), "not json").unwrap();
    let output = Command::new(&program)
        .args(["--port", "0"])
        .env_clear()
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains(SCRIPT_FILE));
}
