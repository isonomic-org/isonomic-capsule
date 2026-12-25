// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the tests of the whole engine share: a scratch Capsule, a bundle of
//! stand-ins, a test model catalogue (`ISONOMIC_MODEL_MANIFEST`) whose
//! model the test serves on loopback, and the engine's own program run on
//! them with a memory floor of zero (`ISONOMIC_MODEL_MEMORY_FLOOR`).
//!
//! The database and the cache are stand-ins that exit at once (the engine
//! serves on without them). The model server is the test program itself:
//! run with `--port` it is the stand-in (`test_support::standin_server`),
//! which is why such a test has no harness of its own. Nothing is fetched.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use isonomic_client::{unix_connector, Client, DownloadStream, Options, SessionUpdate};
use isonomic_proto::manifest::{AgentsAccess, ModelAccess};
use isonomic_proto::models::DownloadOutcome;
use isonomic_proto::Capabilities;
use sha2::{Digest, Sha256};
use supervisor::{cache, postgres};
use test_support::standin_server::{self, Args, Script, REQUESTS_FILE, SCRIPT_FILE};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// An upper bound only: every wait ends as soon as what it waits for is so.
pub const WAIT: Duration = Duration::from_secs(60);
const MODEL: &[u8] = b"a model file served by the test";

/// Run `test` under `name`, or be the model server when started as one.
pub fn main(name: &str, test: impl Future<Output = ()>) {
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
        println!("{name}: test");
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(test);
    println!("test {name} ... ok");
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
pub fn bundle(root: &Path) -> PathBuf {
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

/// The engine's own program, killed outright when dropped.
pub struct Engine(Child);

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Engine {
    /// Start the engine on `root`'s Capsule and wait until it answers. It
    /// does before its core services have settled, which chats don't need.
    pub async fn start(root: &Path) -> (Self, Client) {
        Self::start_with(root, &[]).await
    }

    /// [`Engine::start`], with `more` in the engine's environment.
    pub async fn start_with(root: &Path, more: &[(&str, &str)]) -> (Self, Client) {
        let capsule = capsule(root);
        let child = Command::new(env!("CARGO_BIN_EXE_isonomic-capsule"))
            .env_clear()
            .env("ISONOMIC_CAPSULE_DIR", &capsule)
            .env("ISONOMIC_BUNDLE_DIR", root.join("bundle"))
            .env("HOME", &capsule)
            .env("ISONOMIC_MODEL_MANIFEST", root.join("models.json"))
            .env("ISONOMIC_MODEL_MEMORY_FLOOR", "0")
            // The same whatever computer runs the test.
            .env("ISONOMIC_PROFILE", "standard")
            .envs(more.iter().copied())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut engine = Self(child);
        let shell = shell(root);
        let deadline = Instant::now() + WAIT;
        while let Err(e) = shell.status().await {
            let log = std::fs::read_to_string(capsule.join("logs/engine.log"));
            let ended = engine.0.try_wait().unwrap();
            assert!(ended.is_none(), "the engine ended ({ended:?}): {log:?}");
            assert!(Instant::now() < deadline, "no answer ({e}): {log:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (engine, shell)
    }

    /// Ask the engine to stop, and wait until it has.
    pub async fn stop(mut self, shell: &Client) {
        shell.shutdown().await.unwrap();
        let deadline = Instant::now() + WAIT;
        while self.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the engine did not stop");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

pub fn capsule(root: &Path) -> PathBuf {
    root.join("capsule")
}

/// Make `root`'s Capsule a scratch one, so that its keys may be in memory.
#[allow(dead_code)]
pub fn scratch(root: &Path) {
    std::fs::create_dir(capsule(root)).unwrap();
    let marker = r#"{"format":1,"capsule_id":"0123456789abcdef0123456789abcdef","scratch":true}"#;
    std::fs::write(capsule(root).join("capsule.json"), marker).unwrap();
}

/// The window's connection to the engine on `root`'s Capsule.
fn shell(root: &Path) -> Client {
    Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(capsule_core::CapsulePaths::new(capsule(root)).window_socket()),
        Options::new("test"),
    )
}

/// What the model server is to answer, from its next start on.
pub fn script(root: &Path, script: &str) {
    let server = root.join("bundle/llama-server");
    std::fs::write(server.join(SCRIPT_FILE), script).unwrap();
}

/// The chat requests the model server has had, oldest first.
pub fn asked(root: &Path) -> Vec<serde_json::Value> {
    let file = root.join("bundle/llama-server").join(REQUESTS_FILE);
    let text = std::fs::read_to_string(file).unwrap();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Chat, as the person approved it: agent sessions, on
/// the test catalogue's model.
pub fn chat_manifest() -> isonomic_proto::Manifest {
    isonomic_proto::Manifest {
        id: "com.isonomic.chat".into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess::default()),
            models: Some(ModelAccess {
                ids: vec!["tiny".into()],
                ..Default::default()
            }),
            ..Default::default()
        },
        schemas: vec![],
    }
}

/// Write the test catalogue, whose model this test serves.
/// A scratch Capsule in a folder of its own, with the bundle and the test
/// catalogue, and no chats. Removed when dropped.
#[allow(dead_code)]
pub async fn fresh_capsule() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    bundle(dir.path());
    write_catalogue(dir.path()).await;
    scratch(dir.path());
    dir
}

pub async fn write_catalogue(root: &Path) {
    let text = catalogue(file_server().await);
    std::fs::write(root.join("models.json"), text).unwrap();
}

/// Download the catalogue's model.
pub async fn install_model(shell: &Client) {
    let done = last(&mut shell.models().download("tiny").await.unwrap()).await;
    assert_eq!(done.outcome, Some(DownloadOutcome::Installed), "{done:?}");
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
pub async fn until_turn_end(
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
