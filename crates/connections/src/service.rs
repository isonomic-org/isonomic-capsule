// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The harness's connected-apps service, over the person's connections.
//!
//! A handle is a connection's id and its operations are the tools it
//! offers, and, for a server with resources, reading them
//! ([`resources::OPERATIONS`]). Each owner reaches only the connections
//! [`Access`] allows it ([`crate::access`]): another's are not listed,
//! and a call to one is answered as if it did not exist. Secrets never
//! pass through here.
//! A result is cut to [`MAX_RESULT_BYTES`], saying so, so one tool cannot
//! fill the model's context.

use crate::access::Access;
use crate::{resources, CallOutcome, Connection, Connections, ToolInfo};
use harness_core::future::BoxFuture;
use harness_core::{AppId, Value};
use harness_toolkit::services::{self, ServiceError};
use std::sync::Arc;

/// The most a tool's result gives the model.
pub const MAX_RESULT_BYTES: usize = 16 * 1024;

/// `text` cut to [`MAX_RESULT_BYTES`] at a character boundary.
pub fn capped(mut text: String) -> String {
    if text.len() <= MAX_RESULT_BYTES {
        return text;
    }
    let mut end = MAX_RESULT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n[The result was cut here: it was too long.]");
    text
}

/// Plugs [`Connections`] into the harness, each owner reaching only what
/// [`Access`] allows it.
pub struct Service {
    list: Arc<Connections>,
    access: Arc<dyn Access>,
}

impl Service {
    pub fn new(list: Arc<Connections>, access: Arc<dyn Access>) -> Self {
        Self { list, access }
    }

    /// The ready connections `owner` reaches, with their tools.
    fn reached(&self, owner: &AppId) -> Vec<(Connection, Vec<ToolInfo>)> {
        let allowed = self.access.allowed(owner.as_str());
        let mut ready = self.list.ready();
        ready.retain(|(c, _)| allowed.admits(c));
        ready
    }

    /// Whether `owner` reaches the connection `handle`. One it does not
    /// is answered as if there were none, so its id says nothing.
    fn reaches(&self, owner: &AppId, handle: &str) -> bool {
        self.list
            .get(handle)
            .is_some_and(|c| self.access.allowed(owner.as_str()).admits(&c))
    }
}

fn error(code: &str, message: impl Into<String>) -> ServiceError {
    ServiceError {
        code: code.into(),
        message: message.into(),
    }
}

fn no_such(handle: &str) -> ServiceError {
    error(
        "connection.denied",
        format!("There is no connection {handle}."),
    )
}

/// Text for the model: structured content when a tool gives only that.
fn text_of(out: CallOutcome) -> String {
    match (out.text.is_empty(), out.structured) {
        (true, Some(data)) => data.to_string(),
        _ => out.text,
    }
}

impl services::Connections for Service {
    /// The connected-app tools are offered only while something the owner
    /// reaches is ready, so a session with nothing connected is not told
    /// about tools that cannot work.
    fn offered(&self, owner: &AppId) -> bool {
        !self.reached(owner).is_empty()
    }

    fn list(&self, owner: &AppId) -> BoxFuture<'_, Vec<services::Connection>> {
        let reached = self
            .reached(owner)
            .into_iter()
            .map(|(c, tools)| {
                let mut operations: Vec<String> = tools.into_iter().map(|t| t.name).collect();
                if self.list.offers_resources(&c.id) {
                    operations.extend(resources::OPERATIONS.iter().map(|o| o.to_string()));
                }
                // Only ready connections are reached, so each is ready.
                services::Connection {
                    verified: self.list.reviewed(&c),
                    handle: c.id,
                    label: c.name,
                    operations,
                    state: services::ConnState::Ready,
                }
            })
            .collect();
        Box::pin(async move { reached })
    }

    fn operations(&self, owner: &AppId, handle: &str) -> BoxFuture<'_, Vec<services::Operation>> {
        if !self.reaches(owner, handle) {
            return Box::pin(async { Vec::new() });
        }
        let mut operations: Vec<services::Operation> = self
            .list
            .tools(handle)
            .unwrap_or_default()
            .into_iter()
            .map(|t| services::Operation {
                name: t.name,
                description: t.description,
                input_schema: serde_json::from_value(t.input_schema).unwrap_or_default(),
                // A tool only reads when its server says so.
                reads_only: t.read_only,
            })
            .collect();
        if self.list.offers_resources(handle) {
            operations.extend(resources::operations());
        }
        Box::pin(async move { operations })
    }

    fn call(
        &self,
        owner: &AppId,
        handle: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'_, Result<Value, ServiceError>> {
        let reached = self.reaches(owner, handle);
        let (handle, operation) = (handle.to_string(), operation.to_string());
        Box::pin(async move {
            if !reached {
                return Err(no_such(&handle));
            }
            let arguments = match serde_json::to_value(&input) {
                Ok(serde_json::Value::Null) => serde_json::Value::Object(Default::default()),
                Ok(v) => v,
                Err(_) => return Err(error("connection.bad_input", "The input is not valid.")),
            };
            let unnamed = arguments
                .get("uri")
                .and_then(serde_json::Value::as_str)
                .is_none();
            if operation == resources::OPERATIONS[1] && unnamed {
                let message = "Name the resource to read by its uri.";
                return Err(error("connection.bad_input", message));
            }
            if let Some(answer) = resources::call(&self.list, &handle, &operation, &arguments) {
                return match answer.await {
                    Ok(text) => Ok(Value::from(capped(text))),
                    Err(message) => Err(error("connection.denied", message)),
                };
            }
            match self.list.call(&handle, &operation, arguments).await {
                Ok(out) if out.is_error => Err(error("connection.tool_error", capped(out.text))),
                Ok(out) => Ok(Value::from(capped(text_of(out)))),
                Err(message) => Err(error("connection.denied", message)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Options;
    use harness_toolkit::services::Connections as _;
    use vault::MemoryVault;

    #[test]
    fn nothing_ready_means_the_tools_are_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let list = Connections::open(
            dir.path(),
            Arc::new(MemoryVault::default()),
            Options::default(),
        )
        .unwrap();
        let service = Service::new(list, Arc::new(crate::access::Everyone));
        assert!(!service.offered(&AppId::from("com.isonomic.chat")));
    }
}
