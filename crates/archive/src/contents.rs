// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What of a Capsule is in a snapshot. Only what is named here: a file a
//! later build adds is left out until someone decides about it.

use std::path::Path;

/// Each is saved whole, and put in place whole on a restore. The registry
/// is first, so that nothing else moves if it cannot.
pub(crate) const PARTS: [&str; 6] = [
    REGISTRY,
    "blobs",
    DATABASE,
    "services/vector/storage",
    "agents/workspaces",
    "agents/runs.jsonl",
];

pub(crate) const REGISTRY: &str = "registry.db";
pub(crate) const DATABASE: &str = "services/postgres";

/// Whether a snapshot may hold `path`: plain names under one of [`PARTS`].
pub(crate) fn holds(path: &str) -> bool {
    let plain = path
        .split('/')
        .all(|name| !name.is_empty() && name != "." && name != ".." && !name.contains('\0'));
    plain
        && PARTS.iter().any(|part| {
            let rest = path.strip_prefix(part);
            rest.is_some_and(|rest| {
                rest.is_empty() || (rest.starts_with('/') && !is_file_part(part))
            })
        })
}

fn is_file_part(part: &str) -> bool {
    Path::new(part).extension().is_some()
}
