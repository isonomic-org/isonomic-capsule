// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tool server protocol's client side, over any [`Transport`]: JSON-RPC
//! 2.0 requests for `initialize`, `tools/list` and `tools/call` (and the
//! resources, [`crate::resources`]), and the `notifications/initialized`
//! notification. What the server sends on its own goes to the session's
//! [`Inbox`].

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::inbox::{Inbox, Peer, ServerEvent};
use crate::record::ToolInfo;

/// The protocol revision the engine speaks; a server may answer with an
/// older one it supports, which the engine accepts.
pub const PROTOCOL_VERSION: &str = "2025-11-25";

/// At most this many pages of `tools/list`, so a server cannot keep the
/// engine listing forever.
const MAX_PAGES: usize = 20;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why a request did not get an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The server wants a sign-in. Carries the protected-resource metadata
    /// address its refusal named, if it named one.
    SignIn(Option<String>),
    /// The server refused the access token the person pasted: a sign-in
    /// would not help, a new token would.
    TokenRefused,
    /// The server cannot be reached or cannot answer now, in plain words:
    /// another try later may do.
    Away(String),
    /// Anything else, in plain words to show the person.
    Failed(String),
}

/// What the person is told when a pasted token is refused.
pub const TOKEN_REFUSED: &str = "The server did not accept this access token. Paste a new one.";

impl Failure {
    pub fn failed(message: impl Into<String>) -> Self {
        Failure::Failed(message.into())
    }

    pub fn away(message: impl Into<String>) -> Self {
        Failure::Away(message.into())
    }
}

/// One way to reach a server: send a request and wait for its response,
/// or send a notification.
pub trait Transport: Send + Sync {
    /// Send `message` (a request with an `id`) and return the response
    /// with that id.
    fn request(&self, message: Value) -> BoxFuture<'_, Result<Value, Failure>>;
    /// Send `message` (a notification), with no answer.
    fn notify(&self, message: Value) -> BoxFuture<'_, Result<(), Failure>>;
    /// Learn the protocol revision the server agreed to, for the headers
    /// that need it.
    fn agreed(&self, _version: &str) {}
    /// Hand every message the server sends that is not a response to
    /// `inbox`, and send back the answers it gives. Called before
    /// `initialize`.
    fn attach(&self, _inbox: Inbox) {}
    /// The session is open. `listen`: the server said it may send notices
    /// of its own (lists that change, subscriptions), so a transport that
    /// must ask for them separately does now.
    fn opened(&self, _listen: bool) {}
    /// Let go of the server: end its process, or its session.
    fn close(&self) -> BoxFuture<'_, ()>;
}

/// What a tool call gave back.
#[derive(Debug, Clone, PartialEq)]
pub struct CallOutcome {
    /// Its text content, joined; other content is named, not included.
    pub text: String,
    /// Its structured content, when it gave any.
    pub structured: Option<Value>,
    /// The tool said it failed (`isError`).
    pub is_error: bool,
}

/// A session with one server.
pub struct Session {
    transport: Box<dyn Transport>,
    next: AtomicU64,
    /// What the server said it offers (`capabilities` in its answer to
    /// `initialize`).
    offers: Value,
    /// The server's own notices, until the connection takes them.
    events: Mutex<Option<mpsc::UnboundedReceiver<ServerEvent>>>,
}

impl Session {
    /// Open a session over `transport` for no connection in particular.
    pub async fn open(transport: Box<dyn Transport>) -> Result<Self, Failure> {
        Self::open_with(transport, Peer::default()).await
    }

    /// Open a session over `transport` for `peer`: `initialize`, declaring
    /// what `peer` can answer, then `notifications/initialized`.
    pub async fn open_with(transport: Box<dyn Transport>, peer: Peer) -> Result<Self, Failure> {
        let capabilities = peer.capabilities();
        let (inbox, events) = Inbox::new(peer);
        transport.attach(inbox);
        let mut session = Self {
            transport,
            next: AtomicU64::new(1),
            offers: Value::Null,
            events: Mutex::new(Some(events)),
        };
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": capabilities,
            "clientInfo": {"name": "isonomic-capsule", "version": env!("CARGO_PKG_VERSION")},
        });
        let result = session.request("initialize", params).await?;
        let version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(PROTOCOL_VERSION)
            .to_string();
        session.offers = result.get("capabilities").cloned().unwrap_or(Value::Null);
        session.transport.agreed(&version);
        let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        session.transport.notify(note).await?;
        let listen = [
            "/tools/listChanged",
            "/resources/listChanged",
            "/resources/subscribe",
        ]
        .iter()
        .any(|flag| session.offers(flag));
        session.transport.opened(listen);
        Ok(session)
    }

    /// Whether the server's capabilities hold `pointer` and it is not
    /// `false` (`/resources` for resources at all, `/resources/subscribe`
    /// for subscriptions).
    pub fn offers(&self, pointer: &str) -> bool {
        self.offers
            .pointer(pointer)
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
    }

    /// The server's own notices, once: the connection that owns the
    /// session takes them.
    pub fn take_events(&self) -> Option<mpsc::UnboundedReceiver<ServerEvent>> {
        self.events.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    pub(crate) async fn request(&self, method: &str, params: Value) -> Result<Value, Failure> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = self.transport.request(message).await?;
        result(response, method)
    }

    /// Every tool the server offers, following `nextCursor`.
    pub async fn tools(&self) -> Result<Vec<ToolInfo>, Failure> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let page = self.request("tools/list", params).await?;
            for tool in page
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(info) = tool_info(tool) {
                    tools.push(info);
                }
            }
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    /// Call `name` with `arguments` (a JSON object).
    pub async fn call(&self, name: &str, arguments: Value) -> Result<CallOutcome, Failure> {
        let params = json!({"name": name, "arguments": arguments});
        let result = self.request("tools/call", params).await?;
        Ok(outcome(&result))
    }

    pub async fn close(&self) {
        self.transport.close().await;
    }
}

/// A response's `result`, or its `error` in plain words.
fn result(response: Value, method: &str) -> Result<Value, Failure> {
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("no reason given");
        return Err(Failure::failed(format!(
            "The tool server refused {method}: {message}"
        )));
    }
    response
        .get("result")
        .cloned()
        .ok_or_else(|| Failure::failed(format!("The tool server's answer to {method} was empty.")))
}

/// One entry of `tools/list`. A tool is read-only only when the server
/// says so (`annotations.readOnlyHint`); otherwise it acts.
fn tool_info(tool: &Value) -> Option<ToolInfo> {
    let name = tool.get("name")?.as_str()?.to_string();
    let description = tool
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let read_only = tool
        .pointer("/annotations/readOnlyHint")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let input_schema = tool
        .get("inputSchema")
        .filter(|s| s.is_object())
        .cloned()
        .unwrap_or_else(|| json!({"type": "object"}));
    Some(ToolInfo {
        name,
        description,
        read_only,
        input_schema,
    })
}

fn outcome(result: &Value) -> CallOutcome {
    let mut text = String::new();
    for item in result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let piece = match item.get("type").and_then(Value::as_str) {
            Some("text") => item
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            Some("resource") => item
                .pointer("/resource/text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| "[a resource]".into()),
            Some(kind) => format!("[{kind} content]"),
            None => continue,
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&piece);
    }
    CallOutcome {
        text,
        structured: result.get("structuredContent").cloned(),
        is_error: result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

/// The id of a JSON-RPC message, as a key.
pub(crate) fn id_of(message: &Value) -> Option<String> {
    match message.get("id")? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(format!("\"{s}\"")),
        _ => None,
    }
}

/// Whether `message` is a response (it has `result` or `error`).
pub(crate) fn is_response(message: &Value) -> bool {
    message.get("method").is_none()
        && (message.get("result").is_some() || message.get("error").is_some())
}

/// The answer to a request the server sent the engine: `ping` gets an
/// empty result, anything else "method not found".
pub(crate) fn answer_server(message: &Value) -> Option<Value> {
    let id = message.get("id")?.clone();
    let method = message.get("method")?.as_str()?;
    Some(match method {
        "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
        _ => json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": "method not found"}}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_acts_unless_the_server_says_it_only_reads() {
        let read = json!({"name": "find", "annotations": {"readOnlyHint": true}});
        let act = json!({"name": "send", "description": "Send it.",
                         "inputSchema": {"type": "object", "properties": {}}});
        assert!(tool_info(&read).unwrap().read_only);
        let act = tool_info(&act).unwrap();
        assert!(!act.read_only);
        assert_eq!(act.description, "Send it.");
        assert!(tool_info(&json!({"description": "no name"})).is_none());
    }

    #[test]
    fn a_calls_text_is_joined_and_other_content_named() {
        let result = json!({"content": [
            {"type": "text", "text": "one"},
            {"type": "image", "data": "...", "mimeType": "image/png"},
            {"type": "text", "text": "two"}
        ], "isError": true});
        let out = outcome(&result);
        assert_eq!(out.text, "one\n[image content]\ntwo");
        assert!(out.is_error);
    }

    #[test]
    fn an_error_response_is_said_in_plain_words() {
        let e = result(
            json!({"error": {"code": -1, "message": "no"}}),
            "tools/call",
        );
        assert_eq!(
            e.unwrap_err(),
            Failure::failed("The tool server refused tools/call: no")
        );
    }

    #[test]
    fn servers_requests_are_answered() {
        let ping = answer_server(&json!({"jsonrpc": "2.0", "id": 7, "method": "ping"})).unwrap();
        assert_eq!(ping["result"], json!({}));
        let other = answer_server(&json!({"id": "x", "method": "sampling/createMessage"}));
        assert_eq!(other.unwrap()["error"]["code"], -32601);
        assert!(answer_server(&json!({"method": "notifications/progress"})).is_none());
    }
}
