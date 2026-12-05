// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The knowledge base for agents: `knowledge_search` and `knowledge_read`.
//! Both only read. A document is handed to the model as its Markdown
//! shadow, the form a model reads best. Anyone in the Capsule can write a
//! document, so what they return is marked as untrusted content.

use std::sync::Arc;

use harness_core::future::BoxFuture;
use harness_core::{Concurrency, Effect, Number, ToolKind, ToolSpec, Value};
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};

use crate::{Error, KnowledgeBase};

/// The most characters one result hands the model.
pub const RESULT_CAP: usize = 16_000;

/// Both tools, over one knowledge base.
pub fn tools(kb: Arc<KnowledgeBase>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(SearchTool(Arc::clone(&kb))),
        Arc::new(ReadTool(kb)),
    ]
}

fn spec(name: &str, description: &str, props: &[(&str, &str)], required: &[&str]) -> ToolSpec {
    let properties = Value::object(
        props
            .iter()
            .map(|(k, t)| (*k, Value::object([("type", Value::from(*t))]))),
    );
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema: Value::object([
            ("type", Value::from("object")),
            ("properties", properties),
            ("required", Value::from(required.to_vec())),
        ]),
        kind: ToolKind::Engine,
        effects: vec![Effect::ReadsPrivateData, Effect::IngestsUntrustedContent],
        concurrency: Concurrency::Parallel,
    }
}

fn capped(mut text: String) -> String {
    if let Some((cut, _)) = text.char_indices().nth(RESULT_CAP) {
        text.truncate(cut);
        text.push_str("\n\n[cut: the document goes on]");
    }
    text
}

fn failed(error: Error) -> ToolOutput {
    let code = match error {
        Error::NotFound => "knowledge.not_found",
        _ => "knowledge.unavailable",
    };
    ToolOutput::Done(ToolDone::error(code, &error.to_string()))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|_| Err(Error::Storage("The knowledge base failed.".into())))
}

/// `knowledge_search`.
pub struct SearchTool(pub Arc<KnowledgeBase>);

impl Tool for SearchTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "knowledge_search",
            "Search the shared knowledge base by words. Gives each matching \
             document's id, title and a snippet; read one with knowledge_read.",
            &[("query", "string"), ("limit", "integer")],
            &["query"],
        )
    }

    fn call<'a>(&'a self, input: &'a Value, _cx: &'a ToolCtx) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let Some(query) = input
                .get("query")
                .and_then(Value::as_str)
                .filter(|q| !q.trim().is_empty())
            else {
                return ToolOutput::Done(ToolDone::error(
                    "tool.input",
                    "knowledge_search needs a non-empty `query`.",
                ));
            };
            let limit = match input.get("limit") {
                Some(Value::Number(Number::Unsigned(n))) => Some(*n as usize),
                _ => None,
            };
            let kb = Arc::clone(&self.0);
            let query = query.to_owned();
            let hits = match blocking(move || kb.search(&query, limit)).await {
                Ok(hits) => hits,
                Err(e) => return failed(e),
            };
            if hits.is_empty() {
                return ToolOutput::Done(ToolDone::ok("No document matches."));
            }
            let lines: Vec<String> = hits
                .iter()
                .map(|h| format!("- {} (id {}): {}", h.title, h.id, h.snippet))
                .collect();
            ToolOutput::Done(ToolDone::ok(capped(lines.join("\n"))))
        })
    }
}

/// `knowledge_read`.
pub struct ReadTool(pub Arc<KnowledgeBase>);

impl Tool for ReadTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "knowledge_read",
            "Read one document of the shared knowledge base, as Markdown, by \
             the id knowledge_search gave.",
            &[("id", "string")],
            &["id"],
        )
    }

    fn call<'a>(&'a self, input: &'a Value, _cx: &'a ToolCtx) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let Some(id) = input.get("id").and_then(Value::as_str) else {
                return ToolOutput::Done(ToolDone::error(
                    "tool.input",
                    "knowledge_read needs the document's `id`.",
                ));
            };
            let kb = Arc::clone(&self.0);
            let id = id.to_owned();
            match blocking(move || kb.get(&id)).await {
                Ok(entry) => ToolOutput::Done(ToolDone::ok(capped(entry.markdown))),
                Err(e) => failed(e),
            }
        })
    }
}
