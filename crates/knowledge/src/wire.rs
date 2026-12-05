// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `knowledge` interface as the engine answers it.
//!
//! WIRE CHANGE, NOT YET IN THE SDK. These types are the proposed additions
//! to the SDK's wire types (`isonomic-proto`), shaped like its own: a call is
//! `{"method": "knowledge.search", "params": {...}}`, a reply one
//! snake_case variant, an error a code and a sentence. The proposal is
//! `docs/knowledge-base.md`, section "Wire". Until the SDK carries them the
//! broker cannot route these calls; when it does, its `Call::Knowledge*`
//! variants map one to one onto [`Call`] here, and this module's JSON tests
//! are the contract both sides check.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{Document, Error, Hit, KnowledgeBase, Summary};

/// A `knowledge.*` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    #[serde(rename = "knowledge.list")]
    List,
    #[serde(rename = "knowledge.get")]
    Get(Get),
    #[serde(rename = "knowledge.put")]
    Put(Put),
    #[serde(rename = "knowledge.put_markdown")]
    PutMarkdown(PutMarkdown),
    #[serde(rename = "knowledge.delete")]
    Delete(Delete),
    #[serde(rename = "knowledge.search")]
    Search(Search),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    Editor,
    Markdown,
    #[default]
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Get {
    pub id: String,
    /// Which forms to send; both by default.
    #[serde(default)]
    pub form: Form,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Put {
    /// None makes a new document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Refuse the save unless the document is at this revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<u64>,
    pub document: Document,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutMarkdown {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<u64>,
    pub markdown: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delete {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
    pub query: String,
    /// 1 to 50; 10 by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// One document as `knowledge.get` sends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentReply {
    #[serde(flatten)]
    pub summary: Summary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<Document>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    /// Answer to `knowledge.list`.
    KnowledgeDocuments(Vec<Summary>),
    /// Answer to `knowledge.get`.
    KnowledgeDocument(DocumentReply),
    /// Answer to `knowledge.put` and `knowledge.put_markdown`.
    KnowledgeSaved(Summary),
    /// Answer to `knowledge.delete`.
    KnowledgeDeleted { id: String },
    /// Answer to `knowledge.search`, best first.
    KnowledgeHits(Vec<Hit>),
}

/// Error codes. `not_found`, `bad_request`, `capability_denied` and
/// `internal` exist in the SDK already; `revision_conflict` and
/// `invalid_document` are new.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    NotFound,
    BadRequest,
    CapabilityDenied,
    Internal,
    /// `base_revision` is not the document's revision; see
    /// `current_revision`.
    RevisionConflict,
    /// Not the editor's format, or against one of its rules.
    InvalidDocument,
    #[serde(other)]
    Unrecognized,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct WireError {
    pub code: Code,
    pub message: String,
    /// With `revision_conflict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
}

impl WireError {
    fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            current_revision: None,
        }
    }
}

impl From<Error> for WireError {
    fn from(error: Error) -> Self {
        let message = error.to_string();
        match error {
            Error::NotFound => Self::new(Code::NotFound, message),
            Error::Conflict { current, .. } => Self {
                current_revision: Some(current),
                ..Self::new(Code::RevisionConflict, message)
            },
            Error::Invalid(_) => Self::new(Code::InvalidDocument, message),
            Error::Storage(_) => Self::new(Code::Internal, message),
        }
    }
}

/// Who is calling, as the broker has checked from the token. The shell
/// reads and writes; an app needs the manifest's `knowledge` capability,
/// and `write: true` in it to change anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Shell,
    App {
        write: bool,
    },
    /// An app whose manifest does not ask for the knowledge base.
    None,
}

impl Call {
    pub fn method(&self) -> &'static str {
        match self {
            Call::List => "knowledge.list",
            Call::Get(_) => "knowledge.get",
            Call::Put(_) => "knowledge.put",
            Call::PutMarkdown(_) => "knowledge.put_markdown",
            Call::Delete(_) => "knowledge.delete",
            Call::Search(_) => "knowledge.search",
        }
    }

    pub fn writes(&self) -> bool {
        matches!(self, Call::Put(_) | Call::PutMarkdown(_) | Call::Delete(_))
    }
}

/// The engine side of the interface.
#[derive(Clone, Debug)]
pub struct Wire(pub Arc<KnowledgeBase>);

impl Wire {
    /// Answer one call, off the runtime.
    pub async fn call(&self, access: Access, call: Call) -> Result<Reply, WireError> {
        match (access, call.writes()) {
            (Access::None, _) => {
                return Err(WireError::new(
                    Code::CapabilityDenied,
                    "This app's manifest does not ask to use the knowledge base.",
                ))
            }
            (Access::App { write: false }, true) => {
                return Err(WireError::new(
                    Code::CapabilityDenied,
                    "This app may read the knowledge base but not change it.",
                ))
            }
            _ => {}
        }
        let kb = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || answer(&kb, call))
            .await
            .unwrap_or_else(|_| Err(WireError::new(Code::Internal, "The knowledge base failed.")))
    }
}

fn answer(kb: &KnowledgeBase, call: Call) -> Result<Reply, WireError> {
    Ok(match call {
        Call::List => Reply::KnowledgeDocuments(kb.list()?),
        Call::Get(Get { id, form }) => {
            let entry = kb.get(&id)?;
            Reply::KnowledgeDocument(DocumentReply {
                summary: entry.summary,
                editor: (form != Form::Markdown).then_some(entry.document),
                markdown: (form != Form::Editor).then_some(entry.markdown),
            })
        }
        Call::Put(p) => {
            Reply::KnowledgeSaved(kb.put(p.id.as_deref(), p.base_revision, p.document)?)
        }
        Call::PutMarkdown(p) => {
            Reply::KnowledgeSaved(kb.put_markdown(p.id.as_deref(), p.base_revision, &p.markdown)?)
        }
        Call::Delete(Delete { id, base_revision }) => {
            kb.delete(&id, base_revision)?;
            Reply::KnowledgeDeleted { id }
        }
        Call::Search(Search { query, limit }) => {
            if query.chars().count() > 1000 {
                return Err(WireError::new(
                    Code::BadRequest,
                    "A search is at most 1000 characters.",
                ));
            }
            Reply::KnowledgeHits(kb.search(&query, limit)?)
        }
    })
}
