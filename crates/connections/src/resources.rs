// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A server's resources: listed, read, and subscribed to.
//!
//! Only a server whose `initialize` answer names `resources` is asked; a
//! subscription only when it names `resources.subscribe`. An update the
//! server sends for a subscribed resource is published on
//! [`Connections::resource_updates`]. Sessions read resources through two
//! read-only operations of their own ([`OPERATIONS`]), beside the tools.

use serde::Serialize;
use serde_json::{json, Value};

use crate::rpc::{BoxFuture, Failure, Session};
use crate::Connections;

/// The operations a session reads resources with. A `/` is in neither,
/// so no well-formed tool name is the same.
pub const OPERATIONS: [&str; 2] = ["resources/list", "resources/read"];

/// At most this many pages of `resources/list`.
const MAX_PAGES: usize = 20;

/// One resource a server offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResourceInfo {
    pub uri: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// A subscribed resource changed on its server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceUpdate {
    /// The connection, by id.
    pub connection: String,
    pub uri: String,
}

fn resource_info(item: &Value) -> Option<ResourceInfo> {
    let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_string);
    let uri = text("uri")?;
    Some(ResourceInfo {
        name: text("name").unwrap_or_else(|| uri.clone()),
        uri,
        description: text("description").unwrap_or_default(),
        mime_type: text("mimeType"),
    })
}

/// A `resources/read` answer as text: each part's text, a binary part
/// named with its size and type.
fn contents(result: &Value) -> String {
    let mut text = String::new();
    for part in result
        .get("contents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let piece = match (part.get("text"), part.get("blob")) {
            (Some(Value::String(t)), _) => t.clone(),
            (_, Some(Value::String(blob))) => {
                let kind = part
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("binary");
                // Base64: three bytes in every four characters.
                format!("[{kind} content, about {} bytes]", blob.len() / 4 * 3)
            }
            _ => continue,
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&piece);
    }
    text
}

impl Session {
    /// Every resource the server lists, following `nextCursor`.
    pub async fn resources(&self) -> Result<Vec<ResourceInfo>, Failure> {
        let mut found = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let page = self.request("resources/list", params).await?;
            let items = page.get("resources").and_then(Value::as_array);
            found.extend(items.into_iter().flatten().filter_map(resource_info));
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(found)
    }

    /// The resource at `uri`, as text.
    pub async fn read_resource(&self, uri: &str) -> Result<String, Failure> {
        let result = self.request("resources/read", json!({"uri": uri})).await?;
        Ok(contents(&result))
    }

    /// Ask to be told when the resource at `uri` changes (`subscribe`
    /// true) or no longer (false).
    pub async fn subscription(&self, uri: &str, subscribe: bool) -> Result<(), Failure> {
        let method = match subscribe {
            true => "resources/subscribe",
            false => "resources/unsubscribe",
        };
        self.request(method, json!({"uri": uri})).await.map(|_| ())
    }
}

impl Connections {
    /// Whether the connection is ready and its server offers resources.
    pub fn offers_resources(&self, id: &str) -> bool {
        self.ready_session(id)
            .is_ok_and(|(_, session)| session.offers("/resources"))
    }

    /// The resources a ready connection's server offers.
    pub async fn resources(&self, id: &str) -> Result<Vec<ResourceInfo>, String> {
        let session = self.resource_session(id, "/resources")?;
        let found = session.resources().await;
        found.map_err(|e| self.failed(id, e))
    }

    /// The resource at `uri` on a ready connection, as text.
    pub async fn read_resource(&self, id: &str, uri: &str) -> Result<String, String> {
        let session = self.resource_session(id, "/resources")?;
        let read = session.read_resource(uri).await;
        read.map_err(|e| self.failed(id, e))
    }

    /// Be told on [`Connections::resource_updates`] when the resource at
    /// `uri` changes (`subscribe` true), or no longer (false). Only for a
    /// server that offers subscriptions; it lasts as long as the session.
    pub async fn subscribe_resource(
        &self,
        id: &str,
        uri: &str,
        subscribe: bool,
    ) -> Result<(), String> {
        let session = self.resource_session(id, "/resources/subscribe")?;
        let done = session.subscription(uri, subscribe).await;
        done.map_err(|e| self.failed(id, e))
    }

    /// The session of a ready connection whose server offers `pointer`.
    fn resource_session(&self, id: &str, pointer: &str) -> Result<std::sync::Arc<Session>, String> {
        let (name, session) = self.ready_session(id)?;
        match session.offers(pointer) {
            true => Ok(session),
            false if pointer == "/resources" => Err(format!("{name} offers no resources.")),
            false => Err(format!("{name} offers no subscriptions to its resources.")),
        }
    }
}

/// The resource operations as the model is shown them.
pub fn operations() -> Vec<harness_toolkit::services::Operation> {
    let list = json!({"type": "object", "properties": {}});
    let read = json!({"type": "object", "required": ["uri"],
                      "properties": {"uri": {"type": "string",
                                             "description": "The resource's address, from resources/list."}}});
    [
        (
            OPERATIONS[0],
            "List the resources this connection offers.",
            list,
        ),
        (
            OPERATIONS[1],
            "Read one of this connection's resources by its address.",
            read,
        ),
    ]
    .into_iter()
    .map(
        |(name, description, schema)| harness_toolkit::services::Operation {
            name: name.into(),
            description: description.into(),
            input_schema: serde_json::from_value(schema).unwrap_or_default(),
            reads_only: true,
        },
    )
    .collect()
}

/// Run `operation` if it is one of [`OPERATIONS`]; `None` for a tool.
pub(crate) fn call<'a>(
    list: &'a Connections,
    id: &'a str,
    operation: &str,
    arguments: &Value,
) -> Option<BoxFuture<'a, Result<String, String>>> {
    match operation {
        "resources/list" => Some(Box::pin(async move {
            let found = list.resources(id).await?;
            serde_json::to_string(&found).map_err(|e| e.to_string())
        })),
        "resources/read" => {
            let uri = arguments
                .get("uri")
                .and_then(Value::as_str)
                .map(str::to_string);
            Some(Box::pin(async move {
                let uri = uri.ok_or("Name the resource to read by its uri.")?;
                list.read_resource(id, &uri).await
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_needs_an_address_and_is_named_by_it_without_a_name() {
        let r = resource_info(&json!({"uri": "file:///a.txt", "mimeType": "text/plain"})).unwrap();
        assert_eq!(r.name, "file:///a.txt");
        assert_eq!(r.mime_type.as_deref(), Some("text/plain"));
        assert!(resource_info(&json!({"name": "no address"})).is_none());
    }

    #[test]
    fn text_is_joined_and_binary_named() {
        let result = json!({"contents": [
            {"uri": "a", "text": "one"},
            {"uri": "b", "blob": "AAAA", "mimeType": "image/png"},
            {"uri": "c", "text": "two"}
        ]});
        assert_eq!(
            contents(&result),
            "one\n[image/png content, about 3 bytes]\ntwo"
        );
    }
}
