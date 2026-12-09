// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a model request may carry to a remote provider. A request the
//! harness tagged as holding the person's memories
//! (`PrivacyTag::ContainsMemory`) never leaves this computer: on a
//! connected provider's model it is refused before anything is sent, and
//! the turn fails with the reason. Local models take it as before.

use gateway::Gateway;
use harness_core::{ErrorInfo, PrivacyTag};
use harness_log::ModelRequest;

/// The code a turn refused for its memories fails with.
pub const MEMORY_STAYS_LOCAL: &str = "memory.stays_local";

/// Why such a turn fails, for the person.
pub const MEMORY_REFUSAL: &str = "This chat includes things you asked to be remembered, \
                                  and those never leave this computer. Pick a model that \
                                  runs on this computer, or turn memory off for this chat.";

/// The refusal for `req` on the resolved `model`, if it may not go there.
/// A name is counted as a provider's as `models.stream` would count it, by
/// its listing or its shape, so a provider connected meanwhile opens no gap.
pub(crate) fn refusal(
    gateway: &Gateway,
    model: Option<&str>,
    req: &ModelRequest,
) -> Option<ErrorInfo> {
    let model = model?;
    let memory = req.privacy.contains(&PrivacyTag::ContainsMemory);
    let remote = gateway.remote_info(model).is_some() || gateway.may_be_remote(model);
    match memory && remote {
        true => Some(ErrorInfo::new(MEMORY_STAYS_LOCAL, MEMORY_REFUSAL)),
        false => None,
    }
}
