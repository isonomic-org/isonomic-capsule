// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The harness's connected-apps service, over the person's connections.
//!
//! A handle is a connection's id and its operations are the tools it
//! offers. [`Service`] sees every ready connection; [`Scoped`] sees one
//! session's, narrowed by its project. Secrets never pass through here.
//! A result is cut to [`MAX_RESULT_BYTES`], saying so, so one tool cannot
//! fill the model's context.

use crate::projects::{Projects, Scope};
use crate::Connections;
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

/// Plugs [`Connections`] into the harness.
pub struct Service(pub Arc<Connections>);

fn error(code: &str, message: impl Into<String>) -> ServiceError {
    ServiceError {
        code: code.into(),
        message: message.into(),
    }
}

/// Plugs one session's view of [`Connections`] into the harness: only the
/// connections its project attached, or every one for a session in no
/// project (see [`Projects`]).
pub struct Scoped {
    pub projects: Arc<Projects>,
    pub session: String,
}

impl Scoped {
    fn scope(&self, owner: &AppId) -> Scope {
        self.projects.scope(owner.as_str(), &self.session)
    }
}

/// The ready connections `scope` admits.
fn list(all: &Connections, scope: &Scope) -> Vec<services::Connection> {
    all.ready()
        .into_iter()
        .filter(|(c, _)| scope.admits(&c.id))
        .map(|(c, tools)| services::Connection {
            handle: c.id,
            label: c.name,
            operations: tools.into_iter().map(|t| t.name).collect(),
        })
        .collect()
}

fn operations(all: &Connections, scope: &Scope, handle: &str) -> Vec<services::Operation> {
    if !scope.admits(handle) {
        return Vec::new();
    }
    all.tools(handle)
        .unwrap_or_default()
        .into_iter()
        .map(|t| services::Operation {
            name: t.name,
            description: t.description,
            input_schema: serde_json::from_value(t.input_schema).unwrap_or_default(),
            // A tool only reads when its server says so.
            reads_only: t.read_only,
        })
        .collect()
}

async fn call(
    all: &Connections,
    scope: &Scope,
    handle: &str,
    operation: &str,
    input: Value,
) -> Result<Value, ServiceError> {
    if !scope.admits(handle) {
        let message = "That connection is not attached to this conversation's project.";
        return Err(error("connection.not_attached", message));
    }
    let arguments = match serde_json::to_value(&input) {
        Ok(serde_json::Value::Null) => serde_json::Value::Object(Default::default()),
        Ok(v) => v,
        Err(_) => return Err(error("connection.bad_input", "The input is not valid.")),
    };
    match all.call(handle, operation, arguments).await {
        Ok(out) if out.is_error => Err(error("connection.tool_error", capped(out.text))),
        Ok(out) => {
            // Structured content, when a tool gives only that.
            let text = match (out.text.is_empty(), out.structured) {
                (true, Some(data)) => data.to_string(),
                _ => out.text,
            };
            Ok(Value::from(capped(text)))
        }
        Err(message) => Err(error("connection.denied", message)),
    }
}

impl services::Connections for Service {
    /// The connected-app tools are offered only while something is ready,
    /// so a session with nothing connected is not told about tools that
    /// cannot work.
    fn offered(&self, _owner: &AppId) -> bool {
        !self.0.ready().is_empty()
    }

    fn list(&self, _owner: &AppId) -> BoxFuture<'_, Vec<services::Connection>> {
        let ready = list(&self.0, &Scope::All);
        Box::pin(async move { ready })
    }

    fn operations(&self, _owner: &AppId, handle: &str) -> BoxFuture<'_, Vec<services::Operation>> {
        let operations = operations(&self.0, &Scope::All, handle);
        Box::pin(async move { operations })
    }

    fn call(
        &self,
        _owner: &AppId,
        handle: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'_, Result<Value, ServiceError>> {
        let (handle, operation) = (handle.to_string(), operation.to_string());
        Box::pin(async move { call(&self.0, &Scope::All, &handle, &operation, input).await })
    }
}

impl services::Connections for Scoped {
    fn offered(&self, owner: &AppId) -> bool {
        let scope = self.scope(owner);
        !list(self.projects.connections(), &scope).is_empty()
    }

    fn list(&self, owner: &AppId) -> BoxFuture<'_, Vec<services::Connection>> {
        let ready = list(self.projects.connections(), &self.scope(owner));
        Box::pin(async move { ready })
    }

    fn operations(&self, owner: &AppId, handle: &str) -> BoxFuture<'_, Vec<services::Operation>> {
        let operations = operations(self.projects.connections(), &self.scope(owner), handle);
        Box::pin(async move { operations })
    }

    /// The scope is read again when the call runs, so a connection
    /// detached while its approval waited is not reached.
    fn call(
        &self,
        owner: &AppId,
        handle: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'_, Result<Value, ServiceError>> {
        let (owner, handle, operation) = (owner.clone(), handle.to_string(), operation.to_string());
        Box::pin(async move {
            let scope = self.scope(&owner);
            call(
                self.projects.connections(),
                &scope,
                &handle,
                &operation,
                input,
            )
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryVault, Options};
    use harness_toolkit::services::Connections as _;

    #[test]
    fn nothing_ready_means_the_tools_are_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let list = Connections::open(
            dir.path(),
            Arc::new(MemoryVault::default()),
            Options::default(),
        )
        .unwrap();
        let service = Service(list);
        assert!(!service.offered(&AppId::from("com.isonomic.chat")));
    }
}
