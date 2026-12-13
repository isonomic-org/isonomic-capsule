// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a memory is, as the store gives it and takes it: where it lives,
//! its revisions, the limits every write is held to and the salted hash a
//! session's log names a revision by.
//!
//! These are the shapes of the harness's memory store (its
//! `harness-memory` crate), field for field and code for code, so the
//! store implements the harness's traits by passing each call through once
//! the engine builds on a harness that has them.

use harness_core::{MemoryId, MemoryOp, MemoryRef, MemoryScope, Millis};
use sha2::{Digest, Sha256};

/// The longest memory, in characters.
pub const MAX_CHARS: usize = 500;
/// The most memories one scope holds (one app's, one agent's, or the
/// user's), over all its containers.
pub const MAX_PER_SCOPE: usize = 2_000;
/// How many revisions of a memory are kept: the latest ones. An older
/// revision is deleted with its salt.
pub const REVISIONS_KEPT: usize = 10;

/// Where a memory lives: a scope, whose it is, and for an app's memory an
/// optional container within it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    /// User, app or agent.
    pub scope: MemoryScope,
    /// The app or agent the memory is private to; empty for the user's.
    pub owner: String,
    /// A part of an app's memory, such as one project.
    pub container: Option<String>,
}

impl Place {
    /// About the user, read by every app granted it.
    pub fn user() -> Self {
        Self {
            scope: MemoryScope::User,
            owner: String::new(),
            container: None,
        }
    }

    /// Private to one app, in one of its containers when given.
    pub fn app(app: &str, container: Option<&str>) -> Self {
        Self {
            scope: MemoryScope::App,
            owner: app.to_owned(),
            container: container.map(str::to_owned),
        }
    }

    /// Private to one agent.
    pub fn agent(agent: &str) -> Self {
        Self {
            scope: MemoryScope::Agent,
            owner: agent.to_owned(),
            container: None,
        }
    }

    /// Whether a memory at `at` is within this place: the same scope and
    /// owner, and, when this place names a container, that container.
    pub fn holds(&self, at: &Place) -> bool {
        let same = self.scope == at.scope && self.owner == at.owner;
        same && (self.container.is_none() || self.container == at.container)
    }
}

/// One revision of a memory, as the store gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Memory {
    /// The revision: id, number and salted hash.
    pub reference: MemoryRef,
    /// Where it lives.
    pub place: Place,
    /// The text.
    pub text: String,
    /// When the revision was written.
    pub at: Millis,
}

/// A memory to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Write {
    /// Where it goes.
    pub place: Place,
    /// The text: at most [`MAX_CHARS`] characters, not blank.
    pub text: String,
    /// The memory this one revises, when it does. Without it, a memory in
    /// the same place whose text matches (ignoring case and spacing) is
    /// revised instead of a new one being made.
    pub replaces: Option<MemoryId>,
    /// When it is written.
    pub at: Millis,
}

/// What a write did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// `created` for a new memory, `revised` for a new revision.
    pub op: MemoryOp,
    /// The revision written.
    pub memory: Memory,
}

/// A reference's text, for history and replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    /// The revision's text; its salted hash is the reference's.
    Text(String),
    /// The revision is gone: the memory was deleted, or the revision is
    /// older than the ones kept.
    Deleted,
}

/// A refusal or failure, readable by a person. It never holds the
/// memory's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryError {
    /// A stable code: see [`errors`].
    pub code: &'static str,
    /// A sentence.
    pub message: String,
}

impl MemoryError {
    /// An error with a code and a sentence.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for MemoryError {}

/// The codes of [`MemoryError`].
pub mod errors {
    /// The text is blank.
    pub const EMPTY: &str = "memory.empty";
    /// The text is over [`MAX_CHARS`](crate::MAX_CHARS) characters.
    pub const TOO_LONG: &str = "memory.too_long";
    /// The scope holds [`MAX_PER_SCOPE`](crate::MAX_PER_SCOPE) memories.
    pub const SCOPE_FULL: &str = "memory.scope_full";
    /// No such memory, or it was deleted, or it is not the caller's.
    pub const NOT_FOUND: &str = "memory.not_found";
    /// A revision may not move a memory to another place.
    pub const OTHER_PLACE: &str = "memory.other_place";
    /// The place is not one a memory can live in, or not one the caller
    /// may write to.
    pub const BAD_PLACE: &str = "memory.bad_place";
    /// A reference whose hash is not its revision's.
    pub const HASH_MISMATCH: &str = "memory.hash_mismatch";
    /// The store itself failed.
    pub const BACKEND: &str = "memory.backend";
}

/// A revision's salted hash: SHA-256 over its salt, then its text as
/// UTF-8, in lowercase hex. This is the `hash` of its `memory_ref`.
pub fn salted_hash(salt: &[u8], text: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(salt);
    digest.update(text.as_bytes());
    digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `text` with `salt` must give the reference's hash.
pub fn checked(reference: &MemoryRef, salt: &[u8], text: &str) -> Result<Resolved, MemoryError> {
    if salted_hash(salt, text) == reference.hash {
        return Ok(Resolved::Text(text.to_owned()));
    }
    Err(MemoryError::new(
        errors::HASH_MISMATCH,
        format!(
            "Revision {} of {} does not match its hash.",
            reference.revision, reference.id
        ),
    ))
}

/// The limits on a write's text. The refusal never quotes the text.
pub fn check_text(text: &str) -> Result<(), MemoryError> {
    if text.trim().is_empty() {
        return Err(MemoryError::new(errors::EMPTY, "A memory needs some text."));
    }
    let chars = text.chars().count();
    if chars > MAX_CHARS {
        let msg = format!("A memory is at most {MAX_CHARS} characters; this one is {chars}.");
        return Err(MemoryError::new(errors::TOO_LONG, msg));
    }
    Ok(())
}

/// The form two texts are compared in for a match: lowercase, with runs
/// of spacing as one space and none at the ends.
pub fn normalized(text: &str) -> String {
    let lower = text.to_lowercase();
    lower.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_salted_hash_is_sha256_over_salt_then_text() {
        // SHA-256 of "abc", split as a salt and a text.
        let want = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(salted_hash(b"a", "bc"), want);
        assert_eq!(salted_hash(b"", "abc"), want);
    }

    #[test]
    fn texts_match_ignoring_case_and_spacing() {
        assert_eq!(
            normalized("  Likes SHORT\n answers. "),
            "likes short answers."
        );
    }
}
