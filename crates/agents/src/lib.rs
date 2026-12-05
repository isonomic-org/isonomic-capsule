// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Agents: hosts harness sessions inside the engine (plan:
//! `docs/plans/agents.md`). This crate holds adapters over the harness
//! host's traits only; the loop, policy and event ordering are the harness's.
//!
//! Built so far: the session log and registry on SQLite, and the token
//! resolver with user-action tokens.

pub mod channels;
mod convert;
pub mod deps;
mod model;
mod model_request;
mod scopes;
mod service;
pub mod settle;
mod start;
mod store;
mod tool_calls;

pub use channels::{ChannelStore, Channels};
pub use model::{is_title, GatewayModel, TITLE_QUIET, YIELDED};
pub use scopes::{EngineScopes, USER_ACTION_TTL_SECS};
pub use service::{EngineAgents, MAX_MODEL_NAME};
pub use start::{start, Parts};
pub use store::SqliteSessionStore;
