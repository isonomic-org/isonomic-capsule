// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The project tools: `memory_read`, `memory_write`, `memory_forget` and
//! `project_file`. Each serves the project the session's preset names, in
//! the session's owner app; a session outside a project gets an error it
//! can read. Memory stays on the device, so writing asks no approval.

use std::sync::Arc;

use harness_core::future::BoxFuture;
use harness_core::*;
use harness_log::SessionStore;
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};

use crate::model::{is_project_id, Author, MemoryNote, ProjectError};
use crate::Projects;

/// Every project tool's name, as a project's preset allows them.
pub const TOOL_NAMES: &[&str] = &[
    "memory_read",
    "memory_write",
    "memory_forget",
    "project_file",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Write,
    Forget,
    File,
}

struct ProjectTool {
    kind: Kind,
    projects: Arc<Projects>,
    sessions: Arc<dyn SessionStore>,
}

/// The project tools over `projects`, finding a session's project in
/// `sessions`.
pub fn project_tools(
    projects: Arc<Projects>,
    sessions: Arc<dyn SessionStore>,
) -> Vec<Arc<dyn Tool>> {
    [Kind::Read, Kind::Write, Kind::Forget, Kind::File]
        .into_iter()
        .map(|kind| {
            Arc::new(ProjectTool {
                kind,
                projects: Arc::clone(&projects),
                sessions: Arc::clone(&sessions),
            }) as Arc<dyn Tool>
        })
        .collect()
}

fn schema(props: &[(&str, &str)]) -> Value {
    let required: Vec<&str> = props.iter().map(|(k, _)| *k).collect();
    Value::object([
        ("type", Value::from("object")),
        (
            "properties",
            Value::object(props.iter().map(|(k, d)| {
                (
                    *k,
                    Value::object([
                        ("type", Value::from("string")),
                        ("description", Value::from(*d)),
                    ]),
                )
            })),
        ),
        ("required", Value::from(required)),
    ])
}

fn note_value(note: &MemoryNote) -> Value {
    Value::object([
        ("key", Value::from(note.key.as_str())),
        ("text", Value::from(note.text.as_str())),
        (
            "by",
            Value::from(match note.by {
                Author::Person => "person",
                Author::Model => "model",
            }),
        ),
    ])
}

/// A refusal the model reads, boxed: a tool's output is large.
type Fail = Box<ToolOutput>;

fn failed(e: ProjectError) -> Fail {
    let code = match e {
        ProjectError::Invalid(_) => "invalid_input",
        ProjectError::TooLarge(_) => "too_large",
        ProjectError::NotFound(_) => "not_found",
        ProjectError::Store(_) => "internal",
    };
    Box::new(ToolOutput::Done(ToolDone::error(code, &e.to_string())))
}

fn field<'a>(input: &'a Value, name: &str) -> Result<&'a str, Fail> {
    input.get(name).and_then(Value::as_str).ok_or_else(|| {
        Box::new(ToolOutput::Done(ToolDone::error(
            "invalid_input",
            &format!("{name} is required, as text"),
        )))
    })
}

impl ProjectTool {
    fn name(&self) -> &'static str {
        match self.kind {
            Kind::Read => TOOL_NAMES[0],
            Kind::Write => TOOL_NAMES[1],
            Kind::Forget => TOOL_NAMES[2],
            Kind::File => TOOL_NAMES[3],
        }
    }

    /// The project the session's preset names, in its owner app.
    async fn project_of(&self, cx: &ToolCtx) -> Result<String, Fail> {
        let outside = || {
            Box::new(ToolOutput::Done(ToolDone::error(
                "not_in_project",
                "This conversation is not part of a project, so it has no project memory or files.",
            )))
        };
        let metas = self
            .sessions
            .list_meta(Some(&cx.app))
            .await
            .map_err(|e| failed(ProjectError::Store(format!("{e:?}"))))?;
        let meta = metas.into_iter().find(|m| m.id == cx.session);
        let id = meta.map(|m| m.preset.id.as_str().to_string());
        id.filter(|id| is_project_id(id)).ok_or_else(outside)
    }

    async fn run(&self, input: &Value, cx: &ToolCtx) -> Result<ToolDone, Fail> {
        let project = self.project_of(cx).await?;
        let p = &self.projects;
        match self.kind {
            Kind::Read => {
                let notes = p.store().memory(&cx.app, &project).map_err(failed)?;
                Ok(ToolDone::json(Value::Array(
                    notes.iter().map(note_value).collect(),
                )))
            }
            Kind::Write => {
                let (key, text) = (field(input, "key")?, field(input, "text")?);
                let note = p
                    .put_note(&cx.app, &project, key, text, Author::Model)
                    .await
                    .map_err(failed)?;
                Ok(ToolDone::ok(format!("Saved \"{}\".", note.key)))
            }
            Kind::Forget => {
                let key = field(input, "key")?;
                p.remove_note(&cx.app, &project, key)
                    .await
                    .map_err(failed)?;
                Ok(ToolDone::ok(format!("Forgot \"{}\".", key.trim())))
            }
            Kind::File => {
                let name = field(input, "name")?;
                let file = p.store().file(&cx.app, &project, name).map_err(failed)?;
                Ok(ToolDone::ok(file.text))
            }
        }
    }
}

impl Tool for ProjectTool {
    fn spec(&self) -> ToolSpec {
        let (description, input) = match self.kind {
            Kind::Read => (
                "Read everything you remember about this project, newest first.",
                schema(&[]),
            ),
            Kind::Write => (
                "Remember something for this project's later conversations: a short \
                 note under a key (lowercase letters, digits, _ and -). A note with \
                 the same key is replaced.",
                schema(&[
                    ("key", "A short key, such as diet or deadline."),
                    ("text", "The note, at most a few sentences."),
                ]),
            ),
            Kind::Forget => (
                "Forget a note of this project that is no longer true.",
                schema(&[("key", "The note's key.")]),
            ),
            Kind::File => (
                "Read one of this project's files by its name.",
                schema(&[("name", "The file's name.")]),
            ),
        };
        let mut spec = ToolSpec {
            name: self.name().into(),
            description: description.into(),
            input_schema: input,
            kind: ToolKind::Engine,
            effects: Vec::new(),
            concurrency: Concurrency::Serial,
        };
        if matches!(self.kind, Kind::Read | Kind::File) {
            spec.effects = vec![Effect::ReadsPrivateData];
        }
        spec
    }

    fn offered(&self, app: &AppId) -> bool {
        self.projects.has_projects(app)
    }

    fn call<'a>(&'a self, input: &'a Value, cx: &'a ToolCtx) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            match self.run(input, cx).await {
                Ok(done) => ToolOutput::Done(done),
                Err(out) => *out,
            }
        })
    }
}
