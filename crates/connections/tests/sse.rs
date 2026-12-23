// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The older event-stream transport, against a fake event-stream server on
//! loopback: the stream names its endpoint, answers come back on it (and a
//! server's ping is answered), a dropped stream fails the waiting call and
//! the later ones, an answer past the cap is refused, an endpoint on
//! another origin is never sent anything, a refused token says so, and a
//! connection that is not to an `sse` entry speaks plain HTTP. Hermetic:
//! no network, no real timers.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use connections::catalogue::Catalogue;
use connections::{Connections, NewConnection, Options, Server, State};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Notify};
use vault::MemoryVault;

/// What the fake does and saw.
#[derive(Default)]
struct Seen {
    /// What the `endpoint` event names.
    endpoint: String,
    /// Each POSTed message.
    posts: Vec<Value>,
    /// The authorization header on each request.
    tokens: Vec<String>,
    /// How many streams were opened.
    streams: u32,
    /// Send `tools/call`'s answer past the cap.
    oversized: bool,
    /// Drop the stream at `tools/call`.
    drop_on_call: bool,
    /// The open stream's sender: an event's text, or None to drop it.
    stream: Option<mpsc::UnboundedSender<Option<String>>>,
}

struct Fake {
    port: u16,
    seen: Arc<Mutex<Seen>>,
    /// Told when the engine answers the fake's ping.
    pong: Arc<Notify>,
}

impl Fake {
    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap()
    }
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/sse", self.port)
    }
}

async fn start() -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Seen {
        endpoint: "/messages?session=s1".into(),
        ..Seen::default()
    }));
    let pong = Arc::new(Notify::new());
    let (shared, notify) = (Arc::clone(&seen), Arc::clone(&pong));
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(serve(socket, Arc::clone(&shared), Arc::clone(&notify)));
        }
    });
    Fake { port, seen, pong }
}

/// One request's line, authorization header and body.
async fn read(socket: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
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
    let header = |name: &str| {
        head.lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_string())
    };
    let length: usize = header("content-length")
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
    let line = head.lines().next()?.to_string();
    Some((line, header("authorization").unwrap_or_default(), body))
}

async fn status(socket: &mut TcpStream, status: &str) {
    let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = socket.write_all(reply.as_bytes()).await;
}

async fn serve(mut socket: TcpStream, seen: Arc<Mutex<Seen>>, pong: Arc<Notify>) {
    let Some((line, token, body)) = read(&mut socket).await else {
        return;
    };
    seen.lock().unwrap().tokens.push(token.clone());
    if token != "Bearer tok-1" {
        let challenge = "WWW-Authenticate: Bearer error=\"invalid_token\"\r\n";
        let reply = format!("HTTP/1.1 401 Unauthorized\r\n{challenge}Content-Length: 0\r\n\r\n");
        let _ = socket.write_all(reply.as_bytes()).await;
        return;
    }
    if line.starts_with("GET /sse ") {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let endpoint = {
            let mut s = seen.lock().unwrap();
            s.streams += 1;
            s.stream = Some(tx);
            s.endpoint.clone()
        };
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                    Cache-Control: no-cache\r\nConnection: close\r\n\r\n";
        let first = format!("{head}: hello\n\nevent: endpoint\ndata: {endpoint}\n\n");
        if socket.write_all(first.as_bytes()).await.is_err() {
            return;
        }
        while let Some(Some(event)) = rx.recv().await {
            if socket.write_all(event.as_bytes()).await.is_err() {
                return;
            }
        }
        return; // dropped: the socket closes with this task
    }
    if !line.starts_with("POST /messages?session=s1 ") {
        return status(&mut socket, "405 Method Not Allowed").await;
    }
    let message: Value = serde_json::from_slice(&body).unwrap();
    // Recorded before it is accepted: the engine sends the next message
    // only once this one is, so the record keeps the order it was sent in.
    seen.lock().unwrap().posts.push(message.clone());
    status(&mut socket, "202 Accepted").await;
    let s = seen.lock().unwrap();
    let id = message["id"].clone();
    let result = match message["method"].as_str() {
        None if id == "ping-1" => {
            pong.notify_one();
            return;
        }
        Some("initialize") => json!({"protocolVersion": "2024-11-05", "capabilities": {},
                                     "serverInfo": {"name": "fake", "version": "1"}}),
        Some("tools/list") => json!({"tools": [
            {"name": "search", "annotations": {"readOnlyHint": true}},
            {"name": "delete"}]}),
        Some("tools/call") if s.drop_on_call => {
            if let Some(stream) = &s.stream {
                let _ = stream.send(None);
            }
            return;
        }
        Some("tools/call") if s.oversized => {
            json!({"content": [{"type": "text", "text": "x".repeat(9 << 20)}]})
        }
        Some("tools/call") => {
            json!({"content": [{"type": "text", "text": format!("found {}", message["params"]["arguments"]["q"])}]})
        }
        _ => return,
    };
    let Some(stream) = &s.stream else { return };
    if message["method"] == "tools/call" && !s.oversized {
        let ping = json!({"jsonrpc": "2.0", "id": "ping-1", "method": "ping"});
        let _ = stream.send(Some(format!("event: message\ndata: {ping}\n\n")));
    }
    let answer = json!({"jsonrpc": "2.0", "id": id, "result": result});
    let _ = stream.send(Some(format!("event: message\ndata: {answer}\n\n")));
}

async fn until(connections: &Connections, id: &str, state: State) {
    // Woken by the list's own changes; the timeout only bounds a failing
    // test.
    let mut changes = connections.subscribe();
    let wait = async {
        loop {
            if connections.get(id).map(|c| c.state) == Some(state) {
                return;
            }
            if let Err(tokio::sync::broadcast::error::RecvError::Closed) = changes.recv().await {
                panic!("the list stopped sending changes");
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("{id} never became {state:?}: {:?}", connections.get(id)));
}

/// One `sse` entry, `events`, moved to the fake.
fn catalogue(fake: &Fake) -> Catalogue {
    let entries = r#"{"version": 1, "entries": [{"key": "events", "name": "Events",
        "vendor": "Events Inc", "server": {"url": "https://events.example/sse"},
        "transport": "sse", "auth": {"kind": "token", "header": "authorization",
        "how_to_get": "Make a token in the Events settings."}}]}"#;
    Catalogue::parse(&[("test.json", entries)])
        .unwrap()
        .rebased(&format!("http://127.0.0.1:{}", fake.port))
        .unwrap()
}

fn open(fake: &Fake) -> (tempfile::TempDir, Arc<Connections>) {
    let dir = tempfile::tempdir().unwrap();
    let options = Options {
        catalogue: catalogue(fake),
        // A connection that lost its stream stays so.
        pause: Arc::new(|_| Box::pin(std::future::pending())),
        ..Options::default()
    };
    let list = Connections::open(dir.path(), Arc::new(MemoryVault::default()), options).unwrap();
    (dir, list)
}

fn events(fake: &Fake, key: Option<&str>, token: &str) -> NewConnection {
    NewConnection {
        name: "Events".into(),
        key: key.map(str::to_string),
        server: Server::Remote { url: fake.url() },
        token: Some(token.into()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_come_back_on_the_stream() {
    let fake = start().await;
    let (_dir, list) = open(&fake);
    let added = list.add(events(&fake, Some("events"), "tok-1")).unwrap();
    until(&list, &added.id, State::Ready).await;
    let tools = list.tools(&added.id).unwrap();
    let names: Vec<_> = tools
        .iter()
        .map(|t| (t.name.as_str(), t.read_only))
        .collect();
    assert_eq!(names, [("search", true), ("delete", false)]);

    let out = list.call(&added.id, "search", json!({"q": "x"})).await;
    assert_eq!(out.unwrap().text, "found \"x\"");
    // The fake's ping, sent on the stream before the answer, is answered.
    tokio::time::timeout(Duration::from_secs(10), fake.pong.notified())
        .await
        .expect("the ping is answered");

    let seen = fake.seen();
    assert_eq!(seen.streams, 1);
    let methods: Vec<_> = seen.posts.iter().map(|m| m["method"].clone()).collect();
    assert_eq!(
        methods[..4],
        [
            json!("initialize"),
            json!("notifications/initialized"),
            json!("tools/list"),
            json!("tools/call")
        ]
    );
    // The token went on the stream and on every message.
    assert!(
        seen.tokens.iter().all(|t| t == "Bearer tok-1"),
        "{:?}",
        seen.tokens
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_stream_fails_the_waiting_call_and_the_later_ones() {
    let fake = start().await;
    let (_dir, list) = open(&fake);
    let added = list.add(events(&fake, Some("events"), "tok-1")).unwrap();
    until(&list, &added.id, State::Ready).await;
    fake.seen().drop_on_call = true;
    let error = list
        .call(&added.id, "search", json!({"q": "x"}))
        .await
        .unwrap_err();
    assert!(error.contains("stream ended"), "{error}");
    until(&list, &added.id, State::Failed).await;
    let shown = list.get(&added.id).unwrap().error.unwrap();
    assert!(shown.contains("stream ended"), "{shown}");
    let posts = fake.seen().posts.len();
    let again = list
        .call(&added.id, "search", json!({"q": "y"}))
        .await
        .unwrap_err();
    assert!(again.contains("not connected"), "{again}");
    assert_eq!(
        fake.seen().posts.len(),
        posts,
        "nothing sent on a dead stream"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_past_the_cap_is_refused() {
    let fake = start().await;
    let (_dir, list) = open(&fake);
    let added = list.add(events(&fake, Some("events"), "tok-1")).unwrap();
    until(&list, &added.id, State::Ready).await;
    fake.seen().oversized = true;
    let error = list
        .call(&added.id, "search", json!({"q": "x"}))
        .await
        .unwrap_err();
    assert!(error.contains("too large"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_endpoint_on_another_origin_is_never_sent_anything() {
    let fake = start().await;
    let other = start().await;
    let elsewhere = format!("http://127.0.0.1:{}/messages?session=s1", other.port);
    for named in [
        elsewhere.as_str(),
        "https://evil.example/messages",
        "//evil.example/m",
    ] {
        fake.seen().endpoint = named.to_string();
        let (_dir, list) = open(&fake);
        let added = list.add(events(&fake, Some("events"), "tok-1")).unwrap();
        until(&list, &added.id, State::Failed).await;
        let error = list.get(&added.id).unwrap().error.unwrap();
        assert!(error.contains("another host"), "{error}");
    }
    assert!(fake.seen().posts.is_empty());
    assert!(
        other.seen().tokens.is_empty(),
        "the other origin was never reached"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_token_on_the_stream_says_so() {
    let fake = start().await;
    let (_dir, list) = open(&fake);
    let added = list.add(events(&fake, Some("events"), "tok-old")).unwrap();
    until(&list, &added.id, State::Failed).await;
    let error = list.get(&added.id).unwrap().error.unwrap();
    assert_eq!(error, connections::rpc::TOKEN_REFUSED);
    assert_eq!(fake.seen().streams, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_not_to_an_sse_entry_speaks_plain_http() {
    let fake = start().await;
    let (_dir, list) = open(&fake);
    let custom = list.add(events(&fake, None, "tok-1")).unwrap();
    until(&list, &custom.id, State::Failed).await;
    let error = list.get(&custom.id).unwrap().error.unwrap();
    assert!(error.contains("405"), "{error}");
    assert_eq!(fake.seen().streams, 0, "no stream opened");
}
