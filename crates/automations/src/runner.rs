// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The seam to whatever carries out a step. The engine's runner is
//! [`crate::AgentStep`], over the agents host; tests give their own.

use std::future::Future;
use std::pin::Pin;

use tokio::sync::{oneshot, watch};

use crate::spec::AgentRun;
use crate::store::Ended;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// One agent run to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentOrder {
    pub automation: String,
    /// The run's number in the ledger.
    pub run: i64,
    /// The app whose session it runs in.
    pub app: String,
    /// The automation's name, the session's title.
    pub name: String,
    /// The step, its instructions filled in for this run.
    pub step: AgentRun,
}

/// Carries out agent runs.
pub trait AgentRunner: Send + Sync + 'static {
    /// Run `order` to its end. Send the session's id on `session` as soon as
    /// there is one. When `cancel` turns true, stop the run's turn and end
    /// as [`crate::Status::Cancelled`]. The ended status is one that is
    /// [`crate::Status::ended`].
    fn run(
        &self,
        order: AgentOrder,
        session: oneshot::Sender<String>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<Ended>;
}

/// `instructions` with this run's inputs filled in.
pub fn fill(instructions: &str, scheduled_for: &str, started_at: &str, cause: &str) -> String {
    instructions
        .replace("{{scheduled_for}}", scheduled_for)
        .replace("{{started_at}}", started_at)
        .replace("{{cause}}", cause)
}
