// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Agents: hosts harness sessions inside the engine (plan:
//! `docs/plans/agents.md`). This crate holds adapters over the harness
//! host's traits only; the loop, policy and event ordering are the harness's.
//!
//! Built so far: the session log and registry on SQLite, and the token
//! resolver with user-action tokens.

mod actions;
mod blob_links;
mod blobs;
mod cancel;
mod clients;
mod command;
mod command_tool;
mod components;
mod convert;
pub mod deps;
pub mod files;
mod grants;
mod model;
mod model_events;
mod model_request;
mod once;
mod presence;
mod preset_order;
mod preset_store;
mod privacy;
mod remote_runs;
mod scopes;
mod service;
mod session_stream;
pub mod settle;
mod start;
mod stop_gate;
mod store;
mod title_text;
mod tool_calls;
mod turn_model;
mod workspace;

pub use blobs::EngineBlobs;
pub use clients::ConnectedApps;
pub use command::{
    AgentCommands, RunCommand, Usage, COMMAND_DEADLINE, OUTPUT_CAP, RUN_COMMAND, WORKSPACE_CAP,
    WORKSPACE_CHECK, WORKSPACE_FULL,
};
pub use files::EngineFiles;
pub use grants::EngineGrants;
pub use model::{is_title, GatewayModel, TITLE_QUIET, YIELDED};
pub use privacy::{MEMORY_REFUSAL, MEMORY_STAYS_LOCAL};
pub use remote_runs::{
    Admit, PeerCapsule, Place, RemoteRuns, RunRequest, REMOTE_REFUSED, REMOTE_UNREACHABLE,
};
pub use scopes::{EngineScopes, USER_ACTION_TTL_SECS};
pub use service::{EngineAgents, MAX_MODEL_NAME};
pub use start::{start, start_with_blobs, start_with_files, start_with_grants, Parts};
pub use store::SqliteSessionStore;
