// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The proposed `projects.*` methods (`docs/plans/projects.md`, "Wire"),
//! over JSON. They are additive to the `agents` interface; serving them on
//! the socket needs their `Call` variants in the SDK's proto crate, a
//! change that needs master approval. Until then the broker does not route
//! here, and the tests call [`handle`] directly.

use harness_core::AppId;
use isonomic_proto::{ErrorCode, WireError};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::model::{Author, FileSummary, MemoryNote, Project, ProjectError, ProjectFile};
use crate::{Changes, Projects};

/// Every method, in the order of the plan.
pub const METHODS: &[&str] = &[
    "projects.create",
    "projects.list",
    "projects.get",
    "projects.update",
    "projects.delete",
    "projects.file_put",
    "projects.file_get",
    "projects.file_remove",
    "projects.memory_put",
    "projects.memory_remove",
];

/// Who calls, as the broker resolved the token. An app has passed the
/// `agents` capability check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireCaller {
    Shell,
    App(AppId),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    name: String,
    #[serde(default)]
    instructions: String,
    app: Option<AppId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    archived: Option<bool>,
    app: Option<AppId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    project: String,
    name: Option<String>,
    instructions: Option<String>,
    archived: Option<bool>,
    app: Option<AppId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    project: String,
    name: Option<String>,
    text: Option<String>,
    key: Option<String>,
    app: Option<AppId>,
}

/// `projects.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDetail {
    pub project: Project,
    pub files: Vec<FileSummary>,
    pub memory: Vec<MemoryNote>,
}

/// `projects.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectList {
    pub projects: Vec<Project>,
}

fn bad(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::BadRequest, message)
}

fn error(e: ProjectError) -> WireError {
    let code = match e {
        ProjectError::Invalid(_) => ErrorCode::BadRequest,
        ProjectError::TooLarge(_) => ErrorCode::TooLarge,
        ProjectError::NotFound(_) => ErrorCode::NotFound,
        ProjectError::Store(_) => ErrorCode::Internal,
    };
    WireError::new(code, e.to_string())
}

fn params<T: DeserializeOwned>(value: Value) -> Result<T, WireError> {
    let value = if value.is_null() { json!({}) } else { value };
    serde_json::from_value(value).map_err(|e| bad(e.to_string()))
}

/// Whose projects: an app's own, or the one the shell names.
fn scope(caller: &WireCaller, named: Option<AppId>) -> Result<AppId, WireError> {
    match (caller, named) {
        (WireCaller::App(own), None) => Ok(own.clone()),
        (WireCaller::App(own), Some(named)) if &named == own => Ok(named),
        (WireCaller::App(_), Some(_)) => Err(WireError::new(
            ErrorCode::CapabilityDenied,
            "only the shell names another app",
        )),
        (WireCaller::Shell, Some(named)) => Ok(named),
        (WireCaller::Shell, None) => Err(bad("the shell names the app")),
    }
}

fn required(field: Option<String>, name: &str) -> Result<String, WireError> {
    field.ok_or_else(|| bad(format!("{name} is required")))
}

fn to_value<T: Serialize>(value: T) -> Result<Value, WireError> {
    serde_json::to_value(value).map_err(|e| WireError::new(ErrorCode::Internal, e.to_string()))
}

/// Answer one `projects.*` call. An unknown method is `unknown_method`.
pub async fn handle(
    projects: &Projects,
    caller: &WireCaller,
    method: &str,
    args: Value,
) -> Result<Value, WireError> {
    match method {
        "projects.create" => {
            let p: Create = params(args)?;
            let app = scope(caller, p.app)?;
            let project = projects.create(&app, &p.name, &p.instructions).await;
            to_value(project.map_err(error)?)
        }
        "projects.list" => {
            let p: List = params(args)?;
            let app = scope(caller, p.app)?;
            let list = projects.store().list(Some(&app), p.archived);
            to_value(ProjectList {
                projects: list.map_err(error)?,
            })
        }
        "projects.update" => {
            let p: Update = params(args)?;
            let app = scope(caller, p.app)?;
            let changes = Changes {
                name: p.name,
                instructions: p.instructions,
                archived: p.archived,
            };
            to_value(
                projects
                    .update(&app, &p.project, &changes)
                    .await
                    .map_err(error)?,
            )
        }
        _ => target(projects, caller, method, args).await,
    }
}

/// The methods that name one project.
async fn target(
    projects: &Projects,
    caller: &WireCaller,
    method: &str,
    args: Value,
) -> Result<Value, WireError> {
    if !METHODS.contains(&method) {
        return Err(WireError::new(
            ErrorCode::UnknownMethod,
            format!("no method {method}"),
        ));
    }
    let p: Target = params(args)?;
    let app = scope(caller, p.app)?;
    let id = p.project.as_str();
    match method {
        "projects.get" => {
            let d = projects.store().detail(&app, id).map_err(error)?;
            let files = d.files.iter().map(summary).collect();
            to_value(ProjectDetail {
                project: d.project,
                files,
                memory: d.memory,
            })
        }
        "projects.delete" => {
            projects.delete(&app, id).await.map_err(error)?;
            Ok(json!({}))
        }
        "projects.file_put" => {
            let (name, text) = (required(p.name, "name")?, required(p.text, "text")?);
            let file = projects.put_file(&app, id, &name, &text).await;
            to_value(file.map_err(error)?)
        }
        "projects.file_get" => {
            let name = required(p.name, "name")?;
            to_value(projects.store().file(&app, id, &name).map_err(error)?)
        }
        "projects.file_remove" => {
            let name = required(p.name, "name")?;
            projects.remove_file(&app, id, &name).await.map_err(error)?;
            Ok(json!({}))
        }
        "projects.memory_put" => {
            let (key, text) = (required(p.key, "key")?, required(p.text, "text")?);
            let note = projects
                .put_note(&app, id, &key, &text, Author::Person)
                .await;
            to_value(note.map_err(error)?)
        }
        "projects.memory_remove" => {
            let key = required(p.key, "key")?;
            projects.remove_note(&app, id, &key).await.map_err(error)?;
            Ok(json!({}))
        }
        _ => Err(WireError::new(
            ErrorCode::UnknownMethod,
            format!("no method {method}"),
        )),
    }
}

fn summary(file: &ProjectFile) -> FileSummary {
    FileSummary {
        name: file.name.clone(),
        bytes: file.text.len() as u64,
        added_at: file.added_at,
    }
}
