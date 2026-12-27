// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A relay on 127.0.0.1 for tests. It takes a connection only with the
//! project ID it was made with and a token its issuer signed for it, keeps
//! what is published on a topic and hands it to each other client that
//! subscribes to it, and counts the acknowledgements it gets.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;

/// One `irn_publish` as the relay took it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub topic: String,
    pub message: String,
    pub tag: u32,
    pub ttl: u64,
    pub prompt: bool,
}

#[derive(Default)]
struct State {
    published: Vec<(usize, Published)>,
    subscribers: HashMap<String, Vec<(usize, mpsc::UnboundedSender<Value>)>>,
    /// Which messages, by place in `published`, each client was handed.
    handed: HashSet<(usize, usize)>,
    acks: usize,
    connections: usize,
    refused: usize,
    /// Publishes with this tag are passed on, and never answered.
    unanswered: Option<u32>,
}

/// The relay, for as long as it lives.
pub struct StandInRelay {
    pub url: String,
    pub project_id: String,
    state: Arc<Mutex<State>>,
    task: tokio::task::AbortHandle,
}

impl Drop for StandInRelay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl StandInRelay {
    /// A relay on a port the system picks, that takes `project_id`.
    pub async fn start(project_id: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let url = format!(
            "ws://127.0.0.1:{}",
            listener.local_addr().expect("an address").port()
        );
        let state: Arc<Mutex<State>> = Arc::default();
        let (shared, expected, aud) = (Arc::clone(&state), project_id.to_string(), url.clone());
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (state, expected, aud) = (Arc::clone(&shared), expected.clone(), aud.clone());
                tokio::spawn(serve(stream, state, expected, aud));
            }
        });
        Self {
            url,
            project_id: project_id.to_string(),
            state,
            task: task.abort_handle(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Everything published so far, in order.
    pub fn published(&self) -> Vec<Published> {
        self.state()
            .published
            .iter()
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// How many `irn_subscription`s clients acknowledged.
    pub fn acks(&self) -> usize {
        self.state().acks
    }

    /// From now on, pass on what is published with `tag`, but never answer
    /// the publisher, as a relay that has stalled.
    pub fn never_answer(&self, tag: u32) {
        self.state().unanswered = Some(tag);
    }

    /// Connections taken, and refused.
    pub fn connections(&self) -> (usize, usize) {
        let state = self.state();
        (state.connections, state.refused)
    }
}

fn param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

async fn serve(stream: TcpStream, state: Arc<Mutex<State>>, expected: String, aud: String) {
    let lock = || state.lock().unwrap_or_else(|p| p.into_inner());
    // The callback's type is tungstenite's.
    #[allow(clippy::result_large_err)]
    let check = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        let query = request.uri().query().unwrap_or_default();
        let project = param(query, "projectId") == Some(expected.as_str());
        let claims = param(query, "auth").and_then(crate::auth::verify);
        if project && claims.is_some_and(|c| c.aud == aud && c.exp > c.iat) {
            return Ok(response);
        }
        lock().refused += 1;
        let mut refused = ErrorResponse::new(Some("unauthorized".into()));
        *refused.status_mut() = StatusCode::UNAUTHORIZED;
        Err(refused)
    };
    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, check).await else {
        return;
    };
    let me = {
        let mut state = lock();
        state.connections += 1;
        state.connections
    };
    let (mut sink, mut frames) = socket.split();
    let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
    let mut next_id: u64 = 1;
    loop {
        tokio::select! {
            frame = frames.next() => {
                let Some(Ok(Message::Text(text))) = frame else { break };
                let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                if let Some(answer) = take(&state, me, &out, value) {
                    let _ = out.send(answer);
                }
            }
            Some(mut value) = outgoing.recv() => {
                if value["method"] == "irn_subscription" {
                    value["id"] = json!(next_id);
                    next_id += 1;
                }
                if sink.send(Message::Text(value.to_string().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    for subscribers in lock().subscribers.values_mut() {
        subscribers.retain(|(who, _)| *who != me);
    }
}

/// Do what `value` asks of the relay; the answer, if it asked something.
fn take(
    state: &Mutex<State>,
    me: usize,
    out: &mpsc::UnboundedSender<Value>,
    value: Value,
) -> Option<Value> {
    let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
    let id = value["id"].clone();
    let params = &value["params"];
    let answer = |result: Value| Some(json!({"id": id, "jsonrpc": "2.0", "result": result}));
    match value["method"].as_str() {
        None => {
            if value["result"] == true {
                state.acks += 1;
            }
            None
        }
        Some("irn_subscribe") => {
            let topic = params["topic"].as_str()?.to_string();
            let subs = state.subscribers.entry(topic.clone()).or_default();
            subs.push((me, out.clone()));
            // The answer first, then what the relay held for the topic.
            let _ = out.send(
                json!({"id": id, "jsonrpc": "2.0", "result": crate::crypto::hex(&[me as u8; 32])}),
            );
            let held: Vec<usize> = (0..state.published.len())
                .filter(|at| state.published[*at].1.topic == topic && state.published[*at].0 != me)
                .collect();
            for at in held {
                if state.handed.insert((me, at)) {
                    let _ = out.send(subscription(&state.published[at].1));
                }
            }
            None
        }
        Some("irn_publish") => {
            let published = Published {
                topic: params["topic"].as_str()?.to_string(),
                message: params["message"].as_str()?.to_string(),
                tag: params["tag"].as_u64()? as u32,
                ttl: params["ttl"].as_u64()?,
                prompt: params["prompt"].as_bool().unwrap_or(false),
            };
            let at = state.published.len();
            state.published.push((me, published.clone()));
            let to: Vec<(usize, mpsc::UnboundedSender<Value>)> = state
                .subscribers
                .get(&published.topic)
                .map(|subs| subs.iter().filter(|(who, _)| *who != me).cloned().collect())
                .unwrap_or_default();
            for (who, sender) in to {
                if state.handed.insert((who, at)) {
                    let _ = sender.send(subscription(&published));
                }
            }
            if state.unanswered == Some(published.tag) {
                return None;
            }
            answer(json!(true))
        }
        Some(_) => Some(
            json!({"id": id, "jsonrpc": "2.0", "error": {"code": -32601, "message": "unknown method"}}),
        ),
    }
}

fn subscription(published: &Published) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "irn_subscription",
        "params": {
            "id": "stand-in",
            "data": {
                "topic": published.topic,
                "message": published.message,
                "attestation": null,
                "publishedAt": 0,
                "tag": published.tag,
            },
        },
    })
}
