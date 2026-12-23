// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a server sends the engine on its own: notifications and requests.
//!
//! Every transport hands each message that is not a response to its
//! session's [`Inbox`]. A notice that the server's tools or resources
//! changed, or that a resource the engine subscribed to was updated,
//! becomes a [`ServerEvent`] for the connection to act on. A request is
//! answered: `ping` at once; `elicitation/create` (the server asks the
//! person for something) by the [`Elicitation`] the engine was given, and
//! only then is the capability declared; anything else "method not found".
//! The answer is a future, so a transport never stops reading while the
//! person decides.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

use crate::rpc::BoxFuture;

/// Something a server said that the connection acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// `notifications/tools/list_changed`: list the tools again.
    ToolsChanged,
    /// `notifications/resources/list_changed`.
    ResourcesChanged,
    /// `notifications/resources/updated` for a subscribed resource.
    ResourceUpdated { uri: String },
    /// Not said by the server: its session ended, for the reason given.
    Ended(String),
}

/// A server's request for input from the person (`elicitation/create`,
/// form mode).
#[derive(Clone, Debug, PartialEq)]
pub struct Elicit {
    /// The connection asking, by id, and its name for the person.
    pub connection: String,
    pub name: String,
    /// What the server says it needs, in its own words.
    pub message: String,
    /// The fields it asks for, a flat JSON schema (`requestedSchema`).
    pub schema: Value,
}

/// The person's answer to an [`Elicit`].
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Sent, with the values given for the schema's fields.
    Accept(Map<String, Value>),
    /// Refused.
    Decline,
    /// Dismissed without a choice.
    Cancel,
}

/// Puts a server's question to the person and returns their answer.
pub trait Elicitation: Send + Sync {
    fn ask(&self, request: Elicit) -> BoxFuture<'static, Answer>;
}

/// Who a session speaks for: its connection, and who answers a server's
/// questions.
#[derive(Clone, Default)]
pub struct Peer {
    pub connection: String,
    pub name: String,
    pub elicitation: Option<Arc<dyn Elicitation>>,
}

impl Peer {
    /// The capabilities the engine declares in `initialize`.
    pub fn capabilities(&self) -> Value {
        match self.elicitation {
            Some(_) => json!({"elicitation": {"form": {}}}),
            None => json!({}),
        }
    }
}

/// One session's inbox. Cloned into its transport.
#[derive(Clone)]
pub struct Inbox {
    peer: Peer,
    events: mpsc::UnboundedSender<ServerEvent>,
    /// How many of the server's questions wait on the person now.
    asking: Arc<AtomicUsize>,
}

/// Counts one question while it waits on the person.
struct Asking(Arc<AtomicUsize>);

impl Asking {
    fn start(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Inbox {
    /// An inbox for `peer`, and where its events arrive.
    pub fn new(peer: Peer) -> (Self, mpsc::UnboundedReceiver<ServerEvent>) {
        let (events, received) = mpsc::unbounded_channel();
        let asking = Arc::default();
        (
            Self {
                peer,
                events,
                asking,
            },
            received,
        )
    }

    /// Whether a question of the server's waits on the person: a request
    /// the server has not answered yet may be waiting on that answer, so
    /// its own wait is not counted against it meanwhile.
    pub fn asking(&self) -> bool {
        self.asking.load(Ordering::SeqCst) > 0
    }

    /// The session ended without the engine closing it: `why`, in plain
    /// words.
    pub fn ended(&self, why: &str) {
        let _ = self.events.send(ServerEvent::Ended(why.into()));
    }

    /// Take `message`, a notification or a request from the server. For
    /// a request, the answer to send back once it is ready.
    pub fn receive(&self, message: &Value) -> Option<BoxFuture<'static, Value>> {
        let method = message.get("method").and_then(Value::as_str)?;
        let Some(id) = message.get("id").cloned() else {
            if let Some(event) = event(method, message) {
                // A session that is gone has no one listening: fine.
                let _ = self.events.send(event);
            }
            return None;
        };
        let reply = move |body: Value| {
            let mut answer = json!({"jsonrpc": "2.0", "id": id});
            if let (Some(answer), Value::Object(body)) = (answer.as_object_mut(), body) {
                answer.extend(body);
            }
            answer
        };
        match (method, &self.peer.elicitation) {
            ("ping", _) => {
                let answer = reply(json!({"result": {}}));
                Some(Box::pin(async move { answer }))
            }
            ("elicitation/create", Some(elicitation)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let form = params.get("mode").and_then(Value::as_str).unwrap_or("form") == "form";
                let request = Elicit {
                    connection: self.peer.connection.clone(),
                    name: self.peer.name.clone(),
                    message: params
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    schema: params
                        .get("requestedSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object"})),
                };
                let elicitation = Arc::clone(elicitation);
                let asking = Asking::start(&self.asking);
                Some(Box::pin(async move {
                    let _asking = asking;
                    // Only forms were declared: any other kind is declined
                    // without asking.
                    let answer = match form {
                        true => elicitation.ask(request).await,
                        false => Answer::Decline,
                    };
                    reply(json!({"result": answered(answer)}))
                }))
            }
            _ => {
                let answer =
                    reply(json!({"error": {"code": -32601, "message": "method not found"}}));
                Some(Box::pin(async move { answer }))
            }
        }
    }
}

fn event(method: &str, message: &Value) -> Option<ServerEvent> {
    Some(match method {
        "notifications/tools/list_changed" => ServerEvent::ToolsChanged,
        "notifications/resources/list_changed" => ServerEvent::ResourcesChanged,
        "notifications/resources/updated" => ServerEvent::ResourceUpdated {
            uri: message.pointer("/params/uri")?.as_str()?.to_string(),
        },
        _ => return None,
    })
}

fn answered(answer: Answer) -> Value {
    match answer {
        Answer::Accept(content) => json!({"action": "accept", "content": content}),
        Answer::Decline => json!({"action": "decline"}),
        Answer::Cancel => json!({"action": "cancel"}),
    }
}

/// Route `message` to `inbox` when the transport has one, else answer it
/// as a session without one would: `ping` only.
pub(crate) fn route(inbox: Option<&Inbox>, message: &Value) -> Option<BoxFuture<'static, Value>> {
    match inbox {
        Some(inbox) => inbox.receive(message),
        None => {
            let answer = crate::rpc::answer_server(message)?;
            Some(Box::pin(async move { answer }))
        }
    }
}

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
