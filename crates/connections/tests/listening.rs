// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a remote server over HTTP sends on its own, against a small fake
//! server in the test process on loopback. A server that says its tools
//! may change is listened to: once the session is initialized the engine
//! opens a GET stream with the session's headers and token, a changed
//! tool list sent on it is listed again, and a `ping` on it is answered
//! by a POST with the same id. A server that offers nothing of its own is
//! never sent a GET; one that answers the GET 405 keeps working. A notice
//! inside a POST's event-stream answer, before the response, reaches
//! `resource_updates`, and a request there is answered too. Hermetic: no
//! network, no timers deciding anything.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use connections::{Connections, NewConnection, Options, ResourceUpdate, Server, State};
use serde_json::{json, Value};
use test_support::bound::within;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use vault::MemoryVault;

type Headers = HashMap<String, String>;

/// One request the fake took, in the order it took them.
#[derive(Debug)]
enum Heard {
    Get(Headers),
    Post(Headers, Value),
    Delete,
}

/// What the fake answers with.
struct Script {
    /// Its `capabilities` in the answer to `initialize`.
    capabilities: Value,
    /// Answer the GET 405 rather than with a stream.
    refuse_get: bool,
    /// The tools `tools/list` names.
    tools: Vec<&'static str>,
    /// The open listening stream: each event's text.
    stream: Option<mpsc::UnboundedSender<String>>,
}

struct Fake {
    port: u16,
    script: Arc<Mutex<Script>>,
    heard: mpsc::UnboundedReceiver<Heard>,
}

impl Fake {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/tools", self.port)
    }

    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.script.lock().unwrap()
    }

    /// Send `event`, one event in full, on the listening stream.
    fn push(&self, event: &str) {
        let stream = self.script().stream.clone();
        let stream = stream.expect("the listening stream is open");
        stream.send(event.to_string()).unwrap();
    }

    /// What the fake heard next.
    async fn next(&mut self) -> Heard {
        within("the fake to hear the engine", self.heard.recv())
            .await
            .expect("the fake is running")
    }

    /// The requests heard until the first GET, and its headers.
    async fn until_get(&mut self) -> (Vec<Value>, Headers) {
        let mut before = Vec::new();
        loop {
            match self.next().await {
                Heard::Get(headers) => return (before, headers),
                Heard::Post(_, message) => before.push(message),
                Heard::Delete => panic!("deleted before any GET: {before:?}"),
            }
        }
    }

    /// The POST of a message with `id`, with its headers.
    async fn post_with_id(&mut self, id: &str) -> (Headers, Value) {
        loop {
            if let Heard::Post(headers, message) = self.next().await {
                if message["id"] == id {
                    return (headers, message);
                }
            }
        }
    }

    /// How many GETs were heard until the session was deleted.
    async fn gets_until_deleted(&mut self) -> usize {
        let mut gets = 0;
        loop {
            match self.next().await {
                Heard::Get(_) => gets += 1,
                Heard::Post(..) => {}
                Heard::Delete => return gets,
            }
        }
    }
}

async fn start(capabilities: Value, refuse_get: bool) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = Arc::new(Mutex::new(Script {
        capabilities,
        refuse_get,
        tools: vec!["search"],
        stream: None,
    }));
    let (tell, heard) = mpsc::unbounded_channel();
    let shared = Arc::clone(&script);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(serve(socket, Arc::clone(&shared), tell.clone()));
        }
    });
    Fake {
        port,
        script,
        heard,
    }
}

/// One request: its method, headers (names in lower case) and body.
async fn read(socket: &mut TcpStream) -> Option<(String, Headers, Vec<u8>)> {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let n = socket.read(&mut buf).await.ok()?;
        if n == 0 {
            return None;
        }
        data.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&data[..end]).to_string();
    let mut lines = head.lines();
    let method = lines.next()?.split_whitespace().next()?.to_string();
    let headers: Headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|l| l.parse().ok())
        .unwrap_or(0);
    let mut body = data[end + 4..].to_vec();
    while body.len() < length {
        let n = socket.read(&mut buf).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
    }
    Some((method, headers, body))
}

async fn reply(socket: &mut TcpStream, status: &str, extra: &str, body: &str) {
    let out = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(out.as_bytes()).await;
}

const STREAM_HEAD: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

async fn serve(
    mut socket: TcpStream,
    script: Arc<Mutex<Script>>,
    tell: mpsc::UnboundedSender<Heard>,
) {
    let Some((method, headers, body)) = read(&mut socket).await else {
        return;
    };
    match method.as_str() {
        "GET" => {
            if script.lock().unwrap().refuse_get {
                let _ = tell.send(Heard::Get(headers));
                return reply(&mut socket, "405 Method Not Allowed", "", "").await;
            }
            if socket.write_all(STREAM_HEAD.as_bytes()).await.is_err() {
                return;
            }
            let (events, mut queued) = mpsc::unbounded_channel::<String>();
            script.lock().unwrap().stream = Some(events);
            // Heard once the stream can take events.
            let _ = tell.send(Heard::Get(headers));
            while let Some(event) = queued.recv().await {
                if socket.write_all(event.as_bytes()).await.is_err() {
                    return;
                }
            }
        }
        "DELETE" => {
            let _ = tell.send(Heard::Delete);
            reply(&mut socket, "200 OK", "", "").await;
        }
        _ => {
            let message: Value = serde_json::from_slice(&body).unwrap();
            let _ = tell.send(Heard::Post(headers, message.clone()));
            answer(&mut socket, &script, &message).await;
        }
    }
}

/// The fake's answer to one POSTed message.
async fn answer(socket: &mut TcpStream, script: &Mutex<Script>, message: &Value) {
    let (Some(method), Some(id)) = (message["method"].as_str(), message.get("id")) else {
        // A notification, or the engine's answer to the fake.
        return reply(socket, "202 Accepted", "", "").await;
    };
    let json = "Content-Type: application/json\r\n";
    let respond = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
    match method {
        "initialize" => {
            let capabilities = script.lock().unwrap().capabilities.clone();
            let body = respond(json!({"protocolVersion": "2025-06-18",
                                      "capabilities": capabilities,
                                      "serverInfo": {"name": "fake", "version": "1"}}));
            let extra = format!("{json}mcp-session-id: sess-1\r\n");
            reply(socket, "200 OK", &extra, &body.to_string()).await;
        }
        "tools/list" => {
            let tools: Vec<Value> = script
                .lock()
                .unwrap()
                .tools
                .iter()
                .map(|name| json!({"name": name, "inputSchema": {"type": "object"}}))
                .collect();
            let body = respond(json!({"tools": tools}));
            reply(socket, "200 OK", json, &body.to_string()).await;
        }
        "tools/call" => {
            let text = format!(
                "called {}",
                message["params"]["name"].as_str().unwrap_or("?")
            );
            let body = respond(json!({"content": [{"type": "text", "text": text}]}));
            reply(socket, "200 OK", json, &body.to_string()).await;
        }
        "resources/subscribe" => {
            // Answered on an event stream: an update and a question of the
            // fake's own first, then the response.
            let uri = message["params"]["uri"].clone();
            let notice = json!({"jsonrpc": "2.0", "method": "notifications/resources/updated",
                                "params": {"uri": uri}});
            let ping = json!({"jsonrpc": "2.0", "id": "ping-9", "method": "ping"});
            let response = respond(json!({}));
            let body = format!(
                "{STREAM_HEAD}data: {notice}\n\ndata: {ping}\n\nevent: message\ndata: {response}\n\n"
            );
            let _ = socket.write_all(body.as_bytes()).await;
        }
        _ => {
            let body = json!({"jsonrpc": "2.0", "id": id,
                              "error": {"code": -32601, "message": "method not found"}});
            reply(socket, "200 OK", json, &body.to_string()).await;
        }
    }
}

fn open() -> (tempfile::TempDir, Arc<Connections>) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(MemoryVault::default());
    let list = Connections::open(dir.path(), vault, Options::default()).unwrap();
    (dir, list)
}

/// Add a connection to `fake` with a pasted token, and wait until it is
/// ready. Woken by the list's own changes: subscribed before the first
/// look, so no change is missed.
async fn ready(list: &Arc<Connections>, fake: &Fake) -> String {
    let mut changes = list.subscribe();
    let added = list
        .add(NewConnection {
            name: "Notes".into(),
            key: None,
            server: Server::Remote { url: fake.url() },
            token: Some("tok-1".into()),
        })
        .unwrap();
    let id = added.id;
    within("the connection to be ready", async {
        while list.get(&id).map(|c| c.state) != Some(State::Ready) {
            if let Err(RecvError::Closed) = changes.recv().await {
                panic!("the list stopped sending changes");
            }
        }
    })
    .await;
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_tools_may_change_is_listened_to() {
    let mut fake = start(json!({"tools": {"listChanged": true}}), false).await;
    let (_dir, list) = open();
    let id = ready(&list, &fake).await;

    // Opened after the session was initialized, with its headers and token.
    let (before, headers) = fake.until_get().await;
    let methods: Vec<_> = before.iter().map(|m| m["method"].clone()).collect();
    assert_eq!(
        methods[..2],
        [json!("initialize"), json!("notifications/initialized")],
        "{methods:?}"
    );
    let header = |name: &str| headers.get(name).map(String::as_str);
    assert_eq!(header("accept"), Some("text/event-stream"));
    assert_eq!(header("mcp-session-id"), Some("sess-1"));
    assert_eq!(header("mcp-protocol-version"), Some("2025-06-18"));
    assert_eq!(header("authorization"), Some("Bearer tok-1"));

    // A changed list said on the stream is listed again and published.
    fake.script().tools = vec!["search", "archive"];
    let mut changes = list.subscribe();
    fake.push("data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n");
    within("the new tools to be published", async {
        loop {
            match changes.recv().await {
                Ok(c) if c.id == id && c.tools == 2 => return,
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => panic!("the list stopped sending changes"),
            }
        }
    })
    .await;
    let names: Vec<_> = list
        .tools(&id)
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(names, ["search", "archive"]);
    let out = list.call(&id, "archive", json!({})).await.unwrap();
    assert_eq!(out.text, "called archive");

    // A ping on the stream is answered by a POST with its id.
    fake.push(
        "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":\"ping-7\",\"method\":\"ping\"}\n\n",
    );
    let (headers, pong) = fake.post_with_id("ping-7").await;
    assert_eq!(pong["result"], json!({}));
    assert!(pong.get("method").is_none(), "{pong}");
    assert_eq!(
        headers.get("mcp-session-id").map(String::as_str),
        Some("sess-1")
    );
    assert_eq!(list.get(&id).unwrap().state, State::Ready);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_offering_nothing_of_its_own_is_never_sent_a_get() {
    let mut fake = start(json!({"tools": {}, "resources": {}}), false).await;
    let (_dir, list) = open();
    let id = ready(&list, &fake).await;
    let out = list.call(&id, "search", json!({})).await.unwrap();
    assert_eq!(out.text, "called search");
    // Removing it ends the session: every request it made is heard by then.
    list.remove(&id).await.unwrap();
    assert_eq!(fake.gets_until_deleted().await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_listening_stream_leaves_the_connection_working() {
    let mut fake = start(json!({"tools": {"listChanged": true}}), true).await;
    let (_dir, list) = open();
    let id = ready(&list, &fake).await;
    fake.until_get().await;
    let out = list.call(&id, "search", json!({"q": "x"})).await.unwrap();
    assert_eq!(out.text, "called search");
    assert_eq!(list.get(&id).unwrap().state, State::Ready);
    assert_eq!(list.get(&id).unwrap().error, None);
    // Not asked again in this session.
    list.remove(&id).await.unwrap();
    assert_eq!(fake.gets_until_deleted().await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notice_before_the_response_in_a_posts_stream_reaches_the_updates() {
    let caps = json!({"tools": {}, "resources": {"subscribe": true}});
    let mut fake = start(caps, true).await;
    let (_dir, list) = open();
    let id = ready(&list, &fake).await;
    let mut updates = list.resource_updates();
    list.subscribe_resource(&id, "note://plans", true)
        .await
        .unwrap();
    let update = within("the update to arrive", updates.recv())
        .await
        .unwrap();
    assert_eq!(
        update,
        ResourceUpdate {
            connection: id.clone(),
            uri: "note://plans".into()
        }
    );
    // The question in the same stream is answered by a POST of its own.
    let (_, pong) = fake.post_with_id("ping-9").await;
    assert_eq!(pong["result"], json!({}));
}
