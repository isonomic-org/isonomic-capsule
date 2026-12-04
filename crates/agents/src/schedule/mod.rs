// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Scheduled runs (design: `docs/plans/scheduled-runs.md`): a prompt sent
//! at a time or on a cron rule, each run a new conversation of the app
//! that owns the schedule.
//!
//! - [`Schedules`]: the book of schedules over SQLite, and its changes.
//! - [`Scheduler`]: sends each due run through the harness host.
//! - [`tools`]: `schedule_prompt`, `scheduled_runs` and `cancel_schedule`,
//!   for agents.

mod book;
pub mod cron;
mod runner;
mod store;
pub mod time;
mod tool;

pub use book::{Change, Schedules};
pub use cron::Cron;
pub use runner::Scheduler;
pub use store::ScheduleStore;
pub use time::{FixedOffset, Offset};
pub use tool::tools;

use harness_core::{AppId, Millis, PresetId, SessionId};
use serde::{Deserialize, Serialize};

/// Active schedules one app may hold.
pub const MAX_ACTIVE_PER_APP: usize = 32;
/// The longest prompt a schedule keeps, in bytes.
pub const MAX_PROMPT_BYTES: usize = 16 * 1024;
/// The longest title, in characters.
pub const MAX_TITLE_CHARS: usize = 120;
/// How far in the past a one-off time may be and still run (at once): a
/// time the person typed for "now" is not refused for being a second late.
pub const PAST_GRACE_MS: Millis = 5 * 60_000;

/// When a schedule runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// Once, at this time (milliseconds since the epoch, UTC).
    At(Millis),
    /// On a five-field cron rule, in the person's local time.
    Cron(String),
}

/// Where a schedule stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It will run at `next_at`.
    Active,
    /// A one-off that has run.
    Done,
    /// Cancelled; it never runs again.
    Cancelled,
}

/// A schedule as it is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    /// The app whose conversations the runs are.
    pub owner: AppId,
    pub preset: PresetId,
    /// The model each run's session is created with; `None` runs the
    /// preset's.
    pub model: Option<String>,
    pub title: String,
    pub prompt: String,
    pub when: When,
    pub created_at: Millis,
    /// The session whose agent scheduled it, if an agent did.
    pub created_by: Option<SessionId>,
    /// The next run; `None` once it is done or cancelled.
    pub next_at: Option<Millis>,
    pub state: State,
}

/// What became of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Claimed; its conversation is being made.
    Started,
    /// The prompt is in its conversation; the reply follows there.
    Sent,
    /// It could not be sent; `error` says why.
    Failed,
}

/// One run of a schedule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub schedule: String,
    /// Counted from 1 per schedule.
    pub n: u32,
    /// When it was due.
    pub due_at: Millis,
    /// When the engine began it: later than `due_at` when the engine was
    /// not running then.
    pub started_at: Millis,
    /// The conversation holding the prompt and its reply.
    pub session: Option<SessionId>,
    pub outcome: Outcome,
    pub error: Option<String>,
}

/// What a new schedule needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSchedule {
    pub preset: PresetId,
    pub model: Option<String>,
    /// `None`: the prompt's first words.
    pub title: Option<String>,
    pub prompt: String,
    pub when: When,
    pub created_by: Option<SessionId>,
}

/// Why a schedule call was refused, in words a person or a model can act
/// on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleError {
    /// The request itself is wrong.
    Invalid(String),
    /// The app holds [`MAX_ACTIVE_PER_APP`] active schedules.
    TooMany,
    /// No such schedule, or another app's.
    NotFound,
    /// The store failed.
    Store(String),
}

impl std::fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(why) => f.write_str(why),
            Self::TooMany => write!(
                f,
                "this app already has {MAX_ACTIVE_PER_APP} active schedules; cancel one first"
            ),
            Self::NotFound => f.write_str("no such schedule"),
            Self::Store(e) => write!(f, "the schedules could not be read or written: {e}"),
        }
    }
}

impl std::error::Error for ScheduleError {}
