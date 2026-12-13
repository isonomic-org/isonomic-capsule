// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine binary end to end, as a test of the whole engine drives it:
//! a scratch Capsule, a test model catalogue (`ISONOMIC_MODEL_MANIFEST`)
//! whose model this test serves on loopback, a memory floor of zero
//! (`ISONOMIC_MODEL_MEMORY_FLOOR`), and the stand-in model server in place
//! of the bundled one. Over the SDK's client: the recommended model, its
//! download, one streamed turn stopped after its first word, and that turn
//! continued to its end.
//!
//! The database and the cache are stand-ins that exit at once (the engine
//! serves on without them). The model server is this test program itself:
//! run with `--port` it is the stand-in (`test_support::standin_server`),
//! which is why this test has no harness of its own. Nothing is fetched.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use isonomic_client::{unix_connector, Client, DownloadStream, Options, SessionUpdate};
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::models::DownloadOutcome;
use isonomic_proto::Capabilities;
use sha2::{Digest, Sha256};
use supervisor::{cache, postgres};
use test_support::standin_server::{self, Args, Script, REQUESTS_FILE, SCRIPT_FILE};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// An upper bound only: every wait ends as soon as what it waits for is so.
const WAIT: Duration = Duration::from_secs(60);
const MODEL: &[u8] = b"a model file served by the test";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match standin_server::parse_args(&args) {
        Ok(Args::Serve { host, port }) => return serve_as_standin(&host, port),
        // Started as the model server and asked its version: answer as
        // the stand-in does, never run the test again.
        Ok(Args::Version) => {
            eprintln!("{}", standin_server::VERSION);
            return;
        }
        Err(_) => {}
    }
    if args.iter().any(|a| a == "--list") {
        println!("a_turn_is_stopped_and_continued_on_a_downloaded_model: test");
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(a_turn_is_stopped_and_continued_on_a_downloaded_model());
    println!("test a_turn_is_stopped_and_continued_on_a_downloaded_model ... ok");
}

fn serve_as_standin(host: &str, port: u16) {
    let dir = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let script = Script::read(&dir).unwrap();
    let listener = std::net::TcpListener::bind((host, port)).unwrap();
    let key = std::env::var(standin_server::API_KEY_ENV).ok();
    standin_server::serve(listener, script, key, Some(dir));
}

/// A bundle of stand-ins, each where the app keeps a single program.
fn bundle(root: &Path) -> PathBuf {
    let bundle = root.join("bundle");
    let program = |sidecar: &str, program: &str| {
        let path = bundle.join(sidecar).join(program);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    };
    test_support::write_executable(
        &program(postgres::NAME, "bin/initdb"),
        "#!/bin/sh\n/bin/mkdir -p \"$2\" && echo 18 > \"$2/PG_VERSION\"\n",
    );
    test_support::write_executable(
        &program(postgres::NAME, "bin/postgres"),
        "#!/bin/sh\nexit 1\n",
    );
    test_support::write_executable(
        &program(cache::SIDECAR, cache::PROGRAM),
        "#!/bin/sh\nexit 1\n",
    );
    let server = program("llama-server", "llama-server");
    test_support::copy_executable(&std::env::current_exe().unwrap(), &server);
    std::fs::write(
        server.with_file_name(SCRIPT_FILE),
        r#"{"reply":"One, two, three.","hold_after":1}"#,
    )
    .unwrap();
    bundle
}

/// Serves the model file for any GET.
async fn file_server() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    MODEL.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(MODEL).await;
            });
        }
    });
    port
}

fn catalogue(port: u16) -> String {
    let hash: String = Sha256::digest(MODEL)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!(
        r#"{{"default_chat":"tiny","models":[{{"id":"tiny","name":"Tiny","file_name":"tiny.gguf","source_url":"http://127.0.0.1:{port}/tiny.gguf","sha256":"{hash}","size_bytes":{},"context_length":4096,"capabilities":["chat"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}}}]}}"#,
        MODEL.len()
    )
}

struct Engine(Child);

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Wait for `line` in the engine's log while the engine runs.
fn wait_for(engine: &mut Engine, log: &Path, line: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        if text.contains(line) {
            return;
        }
        let ended = engine.0.try_wait().unwrap();
        assert!(ended.is_none(), "the engine ended ({ended:?}): {text}");
        assert!(Instant::now() < deadline, "no {line:?} in: {text}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

async fn last(stream: &mut DownloadStream) -> isonomic_proto::models::DownloadProgress {
    let mut seen = None;
    loop {
        match tokio::time::timeout(WAIT, stream.next()).await.unwrap() {
            Some(p) => seen = Some(p.unwrap()),
            None => return seen.unwrap(),
        }
    }
}

/// The session's updates until its turn ends: the text that streamed, and
/// the turn's end event.
async fn until_turn_end(
    stream: &mut isonomic_client::SessionStream,
    on_first_text: impl AsyncFnOnce(),
) -> (String, serde_json::Value) {
    let mut text = String::new();
    let mut first = Some(on_first_text);
    loop {
        let next = tokio::time::timeout(WAIT, stream.next()).await;
        match next.expect("no update in time").expect("stream ended") {
            SessionUpdate::Delta(delta) => {
                if delta.kind == harness_core::DeltaKind::Text {
                    text.push_str(&delta.text);
                }
                if let Some(first) = first.take() {
                    first().await;
                }
            }
            SessionUpdate::Event(e) => {
                let value = serde_json::to_value(&*e).unwrap();
                if value["type"] == "turn.end" {
                    return (text, value);
                }
            }
            _ => {}
        }
    }
}

async fn a_turn_is_stopped_and_continued_on_a_downloaded_model() {
    let dir = tempfile::tempdir().unwrap();
    let capsule = dir.path().join("capsule");
    let bundle = bundle(dir.path());
    let manifest = dir.path().join("models.json");
    std::fs::write(&manifest, catalogue(file_server().await)).unwrap();
    let mut engine = Engine(
        Command::new(env!("CARGO_BIN_EXE_isonomic-capsule"))
            .env_clear()
            .env("ISONOMIC_CAPSULE_DIR", &capsule)
            .env("ISONOMIC_BUNDLE_DIR", &bundle)
            .env("HOME", &capsule)
            .env("ISONOMIC_MODEL_MANIFEST", &manifest)
            .env("ISONOMIC_MODEL_MEMORY_FLOOR", "0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let log = capsule.join("logs/engine.log");
    wait_for(&mut engine, &log, "core services did not start");
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("model catalogue: the test catalogue"),
        "{text}"
    );

    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(capsule_core::CapsulePaths::new(&capsule).engine_socket()),
        Options::new("test"),
    );
    let models = shell.models();
    assert_eq!(models.recommended(None).await.unwrap().model, "tiny");
    let done = last(&mut models.download("tiny").await.unwrap()).await;
    assert_eq!(done.outcome, Some(DownloadOutcome::Installed), "{done:?}");

    let manifest = isonomic_proto::Manifest {
        id: "com.isonomic.chat".into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess::default()),
            ..Default::default()
        },
        schemas: vec![],
    };
    let chat = shell.scoped(shell.grant(manifest).await.unwrap());
    let agents = chat.agents();
    let session = agents.create("chat").await.unwrap();
    let mut stream = agents.subscribe(&session, 0).await.unwrap();
    agents.send_text(&session, "Count to three").await.unwrap();
    // The server holds the reply after its first word; the person stops it.
    let (first, ended) = until_turn_end(&mut stream, async || {
        agents.cancel(&session).await.unwrap();
    })
    .await;
    assert_eq!(first, "One, ");
    assert_ne!(ended["stop"], "done", "{ended}");

    agents.continue_reply(&session).await.unwrap();
    let (rest, ended) = until_turn_end(&mut stream, async || {}).await;
    assert_eq!(ended["stop"], "done", "{ended}");
    assert_eq!(rest, "two, three.");
    // The continued request ended with the reply kept so far.
    let asked = std::fs::read_to_string(bundle.join("llama-server").join(REQUESTS_FILE)).unwrap();
    let continued = asked
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|r| r["messages"].as_array().unwrap().last().unwrap()["role"] == "assistant")
        .expect("a continued request");
    let kept = continued["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(kept["content"], "One, ", "{continued}");

    shell.shutdown().await.unwrap();
    let deadline = Instant::now() + WAIT;
    while engine.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the engine did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("stopped"), "{text}");
}
