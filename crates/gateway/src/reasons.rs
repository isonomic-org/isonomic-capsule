// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Models that always reason. Such a model reasons before every answer
//! whatever it is asked, so it cannot answer where reasoning is always off
//! (`ReasoningPolicy::AlwaysOff`). There it is never picked as a default,
//! offered in `models.catalogue` or `models.list`, downloaded or chatted
//! with; one already installed stays in `models.catalogue`, not fitting,
//! so it can still be removed.

use isonomic_model_library::ModelEntry;
use isonomic_proto::{ErrorCode, WireError};
use isonomic_provider::ReasoningPolicy;

/// Why a model that always reasons is refused where reasoning is always
/// off, as the catalogue's `fit_reason` and in refusals.
pub const CANNOT_ANSWER_HERE: &str =
    "this model always reasons, and reasoning is off on this computer";

/// Whether `entry` can answer under `policy` (see
/// [`crate::Catalogue::answers`]).
pub fn answers_under(entry: &ModelEntry, policy: ReasoningPolicy) -> bool {
    !(entry.always_reasons && policy == ReasoningPolicy::AlwaysOff)
}

/// `unsupported`: `id` always reasons and reasoning is off here.
pub(crate) fn cannot_answer_here(id: &str) -> WireError {
    WireError::new(
        ErrorCode::Unsupported,
        format!("{id} cannot be used here: {CANNOT_ANSWER_HERE}"),
    )
}

#[cfg(test)]
#[path = "reasons_tests.rs"]
mod tests;
