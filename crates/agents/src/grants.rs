// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The harness's grants trait over the engine's permissions: every answer
//! is the identity check function's, over the grants the person issued
//! (`identity::permissions`). The host asks to decide whether to ask the
//! person; a kit's service asks again at the moment it acts.

use harness_core::access::{GrantAnswer, HeldGrant, Scope};
use harness_core::{AppId, Effect, Remember, SessionId};
use harness_toolkit::Grants;
use identity::permissions::Permissions;

/// The engine's grants, as the agents host sees them.
#[derive(Clone)]
pub struct EngineGrants(pub Permissions);

impl Grants for EngineGrants {
    fn held(&self, app: &AppId, session: &SessionId) -> Vec<HeldGrant> {
        self.0.held(app, session)
    }

    fn check(
        &self,
        app: &AppId,
        session: &SessionId,
        effect: &Effect,
        scope: &Scope,
    ) -> GrantAnswer {
        self.0.check(app, session, effect, scope)
    }

    fn remember(
        &self,
        app: &AppId,
        session: &SessionId,
        effect: &Effect,
        scope: &Scope,
        how: &Remember,
    ) {
        self.0.remember(app, session, effect, scope, how);
    }

    fn forget(&self, sessions: &[SessionId]) {
        self.0.forget(sessions);
    }
}
