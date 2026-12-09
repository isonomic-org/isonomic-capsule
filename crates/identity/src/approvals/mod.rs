// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The person's one-use approvals of "ask first" uses.
//!
//! When a grant says "ask first", the person's answer becomes a signed
//! approval (`id_grants::Approval`) of exactly one use: this caller, this
//! action, this resource, under this chain, before a set time. The engine
//! checks it with `id_check::verify_approval`, records it as used here, and
//! only then acts (persist, then act).
//!
//! The engine both signs and checks these approvals. So they bind an
//! approval to exactly its action and resource, expire, cannot be used
//! twice and leave a record; they give no protection against a compromised
//! engine, which holds the keys that sign them.
//!
//! The person's "allow once" answers are made into approvals and acted on
//! in `permissions::once`.

mod used;

/// An approval's id, as the record keeps it.
pub use id_grants::ApprovalId;
pub use used::{Refused, UsedApprovals, SWEEP_EVERY, SWEEP_SLACK_SECS};
