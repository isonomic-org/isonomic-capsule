// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What an automation is: a name, a trigger, what to do about fires the
//! computer slept through, and its one step, an agent run.

use serde::{Deserialize, Serialize};

use crate::trigger::{Schedule, Trigger};

/// The longest name, in characters.
pub const MAX_NAME: usize = 200;

/// The longest instructions, in bytes.
pub const MAX_INSTRUCTIONS: usize = 32 * 1024;

/// The longest preset or model name, in bytes.
pub const MAX_ID: usize = 200;

/// The shortest and longest time an agent run may take, in seconds.
pub const MIN_WALL_SECS: u64 = 10;
pub const MAX_WALL_SECS: u64 = 24 * 3600;

/// How long an agent run may take unless its automation says.
pub const DEFAULT_WALL_SECS: u64 = 15 * 60;

/// What to do with fires missed while the computer slept or the engine
/// was not running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissedRuns {
    /// One run for the most recent missed fire, if it is no older than
    /// [`crate::plan::LOOKBACK_SECS`]; the older ones are recorded as
    /// skipped.
    #[default]
    Latest,
    /// None: every missed fire is recorded as skipped.
    None,
}

/// The one step type: start a session of an agent preset of the
/// automation's app, send it the instructions, and wait for its turn to end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRun {
    /// The preset the session is created with.
    pub preset: String,
    /// A model in place of the preset's, checked as a session's is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What the agent is asked. `{{scheduled_for}}`, `{{started_at}}` and
    /// `{{cause}}` are filled in for each run, so the instructions can say
    /// what to do when a run comes late.
    pub instructions: String,
    /// The longest the run may take, in seconds; then its turn is stopped.
    #[serde(default = "default_wall")]
    pub wall_clock_secs: u64,
}

fn default_wall() -> u64 {
    DEFAULT_WALL_SECS
}

/// An automation as its app describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    pub name: String,
    pub trigger: Trigger,
    #[serde(default)]
    pub missed: MissedRuns,
    pub step: AgentRun,
}

fn id_field(what: &str, text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err(format!("the {what} is blank"));
    }
    if text.len() > MAX_ID || text.chars().any(char::is_control) {
        return Err(format!(
            "the {what} is longer than {MAX_ID} bytes or holds a control character"
        ));
    }
    Ok(())
}

impl Spec {
    /// Check every field; the trigger's schedule on success.
    pub fn check(&self) -> Result<Schedule, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("the name is blank".into());
        }
        if name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
            return Err(format!(
                "the name is longer than {MAX_NAME} characters or holds a control character"
            ));
        }
        id_field("preset", &self.step.preset)?;
        if let Some(model) = &self.step.model {
            id_field("model", model)?;
        }
        if self.step.instructions.trim().is_empty() {
            return Err("the instructions are blank".into());
        }
        if self.step.instructions.len() > MAX_INSTRUCTIONS {
            return Err(format!(
                "the instructions are longer than {MAX_INSTRUCTIONS} bytes"
            ));
        }
        let wall = self.step.wall_clock_secs;
        if !(MIN_WALL_SECS..=MAX_WALL_SECS).contains(&wall) {
            return Err(format!(
                "a run's time limit is {MIN_WALL_SECS} seconds to a day; {wall} is outside that"
            ));
        }
        self.trigger.schedule()
    }
}
