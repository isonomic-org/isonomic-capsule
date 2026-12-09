// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Agents: hosts harness sessions inside the engine (plan:
//! `docs/plans/agents.md`). This crate holds adapters over the harness
//! host's traits only; the loop, policy and event ordering are the harness's.
//!
//! Built so far: the session log and registry on SQLite, and the token
//! resolver with user-action tokens.

mod clients;
mod command;
mod convert;
pub mod deps;
mod grants;
mod model;
mod model_request;
mod scopes;
mod service;
mod session_stream;
pub mod settle;
mod start;
mod stop_gate;
mod store;
mod tool_calls;
mod turn_model;
mod workspace;

pub use clients::ConnectedApps;
pub use command::{
    AgentCommands, RunCommand, Usage, COMMAND_DEADLINE, OUTPUT_CAP, RUN_COMMAND, WORKSPACE_CAP,
    WORKSPACE_CHECK,
};
pub use grants::EngineGrants;
pub use model::{is_title, GatewayModel, TITLE_QUIET, YIELDED};
pub use scopes::{EngineScopes, USER_ACTION_TTL_SECS};
pub use service::{EngineAgents, MAX_MODEL_NAME};
pub use start::{start, start_with_grants, Parts};
pub use store::SqliteSessionStore;
