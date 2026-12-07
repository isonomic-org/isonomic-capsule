// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What apps asked for and have no grant for, remembered until something
//! changes.
//!
//! A call whose resource is not recorded, or whose app holds no grants,
//! is answered by issuing the app's grants and checking again: that is how
//! an app approved by an earlier build catches up. When everything its
//! manifest gives has been issued and the call is still not covered,
//! issuing again will not change the answer. Without this, every such call
//! went to a blocking thread, wrote the app's resources again and dropped
//! what the check had cached.
//!
//! A miss is remembered for the version of things it was found in. The
//! version moves on every approval, on the catch-up of apps approved
//! before the person's ID existed, when the catch-up inside a check
//! records a resource that was not there (another app may have asked for
//! that very name), and when the person's ID changes. A miss from an
//! earlier version counts for nothing, and one found while the version
//! moved is not remembered at all.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};

use crate::check::Target;

/// Misses kept at most. An app that asks for ever new names starts over.
const KEPT: usize = 1024;

#[derive(Default)]
struct State {
    version: u64,
    /// App id and what it asked for, all found in `version`.
    missed: HashSet<(String, Target)>,
}

#[derive(Default)]
pub(crate) struct Misses(Mutex<State>);

impl Misses {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The version of things now, to hand back with a miss found in it.
    pub(crate) fn version(&self) -> u64 {
        self.state().version
    }

    /// Something that decides a check has changed: every miss is forgotten.
    pub(crate) fn changed(&self) {
        let mut state = self.state();
        state.version += 1;
        state.missed.clear();
    }

    /// `app` has no grant for `target`, found as of `version`. Not kept if
    /// anything has changed since.
    pub(crate) fn remember(&self, version: u64, app: &str, target: Target) {
        let mut state = self.state();
        if state.version != version {
            return;
        }
        if state.missed.len() >= KEPT {
            state.missed.clear();
        }
        state.missed.insert((app.to_string(), target));
    }

    /// Whether `app` is known to have no grant for `target`.
    pub(crate) fn known(&self, app: &str, target: &Target) -> bool {
        let state = self.state();
        if state.missed.is_empty() {
            return false;
        }
        state.missed.contains(&(app.to_string(), target.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(name: &str) -> Target {
        Target::Schema(name.into())
    }

    #[test]
    fn a_miss_is_known_until_something_changes() {
        let misses = Misses::default();
        assert!(!misses.known("a", &schema("s")));
        misses.remember(misses.version(), "a", schema("s"));
        assert!(misses.known("a", &schema("s")));
        // Only that app, and only that target.
        assert!(!misses.known("b", &schema("s")));
        assert!(!misses.known("a", &schema("t")));
        assert!(!misses.known("a", &Target::Space));

        misses.changed();
        assert!(!misses.known("a", &schema("s")));
    }

    #[test]
    fn a_miss_found_before_a_change_is_not_kept_after_it() {
        let misses = Misses::default();
        let found_in = misses.version();
        // An approval lands while the check that found the miss is running.
        misses.changed();
        misses.remember(found_in, "a", schema("s"));
        assert!(!misses.known("a", &schema("s")));
    }

    #[test]
    fn what_is_kept_is_bounded() {
        let misses = Misses::default();
        let version = misses.version();
        for n in 0..=KEPT {
            misses.remember(version, "a", schema(&format!("s{n}")));
        }
        assert_eq!(misses.state().missed.len(), 1);
        assert!(misses.known("a", &schema(&format!("s{KEPT}"))));
    }
}
