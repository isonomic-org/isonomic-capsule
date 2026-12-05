// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The connected-app tools (`connections`, `connection_read`,
//! `connection_act`), narrowed to each session's project.
//!
//! The harness's tools see a service by owner app only. Each call here
//! knows its session, so it runs the harness's own tool over a
//! [`Scoped`] service for that session. The specs are the harness's
//! unchanged, so the policy treats them exactly as before:
//! `connection_act` still waits for the person's approval, and the
//! scope is read again when an approved call runs.

use crate::projects::Projects;
use crate::service::Scoped;
use harness_core::future::BoxFuture;
use harness_core::{AppId, ToolSpec, Value};
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};
use std::sync::Arc;

/// One connected-app tool, run for its session's project.
pub struct ProjectTool {
    spec: ToolSpec,
    projects: Arc<Projects>,
}

/// The three tools over `projects`, ready to register.
pub fn project_tools(projects: Arc<Projects>) -> Vec<Arc<dyn Tool>> {
    let template = Arc::new(crate::service::Service(Arc::clone(projects.connections())));
    harness_toolkit::connected(template)
        .into_iter()
        .map(|tool| {
            Arc::new(ProjectTool {
                spec: tool.spec(),
                projects: Arc::clone(&projects),
            }) as Arc<dyn Tool>
        })
        .collect()
}

impl Tool for ProjectTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    /// Decided when a session is made, before it can join a project, so
    /// this asks what any session of the app could reach: something ready.
    fn offered(&self, _app: &AppId) -> bool {
        !self.projects.connections().ready().is_empty()
    }

    fn call<'a>(&'a self, input: &'a Value, cx: &'a ToolCtx) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let scoped = Arc::new(Scoped {
                projects: Arc::clone(&self.projects),
                session: cx.session.as_str().to_string(),
            });
            let tool = harness_toolkit::connected(scoped)
                .into_iter()
                .find(|t| t.spec().name == self.spec.name);
            match tool {
                Some(tool) => tool.call(input, cx).await,
                None => ToolOutput::Done(ToolDone::error(
                    "tool.unavailable",
                    "This tool is not available.",
                )),
            }
        })
    }
}
