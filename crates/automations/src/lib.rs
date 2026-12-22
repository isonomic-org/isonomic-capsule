// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Local automations: an app's agent runs started by the engine on a
//! schedule, while the computer is on, whether or not the window is open.
//!
//! - An automation ([`Spec`]) has a name, a [`Trigger`] (a cron schedule in
//!   a named time zone, an interval, one time, or only "Run now"), a rule
//!   for fires the computer slept through ([`MissedRuns`]) and one step,
//!   an [`AgentRun`].
//! - Automations and the ledger of their runs are kept in `registry.db`
//!   ([`store`]). A fire is started at most once.
//! - [`Automations`] looks at every schedule ([`plan`]) at each fire and
//!   at least every 30 seconds; it starts what is due, records what was
//!   missed or skipped, runs at most a few runs at once, and never two of
//!   one automation.
//! - The step runs through an [`AgentRunner`]; the engine's is
//!   [`AgentStep`], over the agents interface, as the automation's app.

mod agent_step;
pub mod cron;
mod execute;
pub mod plan;
mod runner;
mod service;
mod spec;
pub mod store;
pub mod trigger;
pub mod zoned;

pub use agent_step::{AgentStep, Owners};
pub use plan::Cause;
pub use runner::{fill, AgentOrder, AgentRunner, BoxFuture};
pub use service::{wait_for, Automations, Change, Error, Limits, MAX_PAGE, MAX_WAIT};
pub use spec::{AgentRun, MissedRuns, Spec, DEFAULT_WALL_SECS};
pub use store::{Automation, Ended, Run, Status};
pub use trigger::{presets, Schedule, Trigger};
