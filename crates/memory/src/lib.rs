// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Memory in the engine: the small store of things the person asked
//! Isonomic to remember, kept in the Capsule's `registry.db` beside the
//! session log, so a backup or a salvage of the registry carries it.
//!
//! - [`MemoryRecords`]: the store, with the calls and rules of the
//!   harness's memory store and resolver (immutable revisions, the latest
//!   ten kept, 500 characters per memory, 2,000 memories per scope, a
//!   random salt per revision); `tests/contract.rs` holds it to them. A
//!   delete takes every revision and salt at once and overwrites them in
//!   the file. Purging an app's sessions leaves its memory.
//! - [`Memories`]: the engine's side of the memory interface: what the
//!   shell and each app may list, search, read, add, edit, forget and
//!   reset, and a feed of changes.
//!
//! Every change is committed before it is published. No change, error or
//! log line here holds a memory's text; only a read does.
//!
//! The harness decides what a model may save (the evidence rule, the
//! never-store checks, the session's class); this crate stores what it is
//! given and checks who may reach it.

mod access;
mod model;
mod rows;
mod store;

pub use access::{Caller, Cursor, Feed, Memories, Next, Page, MAX_PAGE};
pub use harness_core::{MemoryId, MemoryOp, MemoryRef, MemoryScope};
pub use model::{
    check_text, checked, errors, normalized, salted_hash, Memory, MemoryError, Place, Resolved,
    Saved, Write, MAX_CHARS, MAX_PER_SCOPE, REVISIONS_KEPT,
};
pub use store::MemoryRecords;

/// A committed change to one memory. It names the revision and where the
/// memory lives, never its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Created, revised or deleted.
    pub op: MemoryOp,
    /// The revision written, or the one that was current when deleted.
    pub reference: MemoryRef,
    /// Where the memory lives.
    pub place: Place,
}
