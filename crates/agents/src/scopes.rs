// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The harness host's `ScopeResolver` over the engine's approved apps, and
//! the user-action tokens that let a person's decision through.
//!
//! A capability token resolves exactly as the broker resolves it: to the
//! app it was issued for, from its approved manifest. Every app the engine
//! grants is first-party (the shell approves it from its manifest); Views
//! and third-party code get their own kinds when they arrive.
//!
//! A user-action token is minted when the shell reports that a person acted
//! on one approval, question, ask card or shown component. It is random,
//! works once, only for that caller and that target in that session, and
//! expires after `USER_ACTION_TTL_SECS` on the engine's clock.
//! Tokens live in memory only: an engine restart forgets them, and the
//! person acts again.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};

use broker::Apps;
use capsule_core::Clock;
use harness_core::{ApprovalId, QuestionId, SessionId};
use harness_host::user_actions::Target;
use harness_host::{
    AppKind, Caller, CapabilityToken, HostError, Scope, ScopeResolver, UserActionToken,
};
use isonomic_proto::Token;

/// How long a person's action stays good for.
pub const USER_ACTION_TTL_SECS: i64 = 120;

struct Minted {
    scope: Scope,
    session: SessionId,
    target: Target,
    expires_unix: i64,
}

pub struct EngineScopes {
    apps: Arc<Apps>,
    clock: Arc<dyn Clock>,
    actions: Mutex<HashMap<String, Minted>>,
}

fn random_hex() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl EngineScopes {
    pub fn new(apps: Arc<Apps>, clock: Arc<dyn Clock>) -> Self {
        Self {
            apps,
            clock,
            actions: Mutex::new(HashMap::new()),
        }
    }

    /// The manifest the shell approved for `app`, as it stands now.
    pub fn manifest_of(&self, app: &str) -> Option<isonomic_proto::Manifest> {
        self.apps
            .manifests()
            .ok()?
            .into_iter()
            .find(|m| m.id == app)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Minted>> {
        self.actions.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A person acted on `target` in `session` for `caller`: the token
    /// that proves it. The host asks about it only while the target is
    /// open, and ids of targets are never given twice in a session.
    pub fn mint(
        &self,
        caller: &Caller,
        session: &SessionId,
        target: Target,
    ) -> std::io::Result<UserActionToken> {
        let token = random_hex()?;
        let now = self.clock.now_unix();
        let mut actions = self.lock();
        // Expired tokens are dropped whenever a new one is minted.
        actions.retain(|_, minted| minted.expires_unix > now);
        actions.insert(
            token.clone(),
            Minted {
                scope: caller.scope.clone(),
                session: session.clone(),
                target,
                expires_unix: now + USER_ACTION_TTL_SECS,
            },
        );
        Ok(UserActionToken(token))
    }
}

impl ScopeResolver for EngineScopes {
    fn resolve(&self, capability: &CapabilityToken) -> Result<Caller, HostError> {
        let manifest = self
            .apps
            .manifest(&Token::new(capability.0.clone()))
            .map_err(|_| HostError::Unauthorized)?;
        Ok(Caller::app(&manifest.id, AppKind::FirstParty))
    }

    fn verify_user_action(
        &self,
        caller: &Caller,
        token: &UserActionToken,
        session: &SessionId,
        approval: &ApprovalId,
    ) -> bool {
        let target = Target::Approval(approval.clone());
        self.verify_action(caller, token, session, &target)
    }

    fn verify_answer_action(
        &self,
        caller: &Caller,
        token: &UserActionToken,
        session: &SessionId,
        question: &QuestionId,
    ) -> bool {
        let target = Target::Question(question.clone());
        self.verify_action(caller, token, session, &target)
    }

    fn verify_action(
        &self,
        caller: &Caller,
        token: &UserActionToken,
        session: &SessionId,
        target: &Target,
    ) -> bool {
        // Spent on the first try, right or wrong, so a token is never
        // guessed at twice.
        let Some(minted) = self.lock().remove(&token.0) else {
            return false;
        };
        minted.scope == caller.scope
            && &minted.session == session
            && minted.target == minted_as(target)
            && self.clock.now_unix() < minted.expires_unix
    }
}

/// The target a token for `asked` was minted for. The window mints an
/// approval's token by its id, with no digest of the card it showed, so an
/// approval as shown is decided by the approval's own token.
fn minted_as(asked: &Target) -> Target {
    match asked {
        Target::Shown { approval, .. } => Target::Approval(approval.clone()),
        other => other.clone(),
    }
}

#[cfg(test)]
#[path = "scopes_tests.rs"]
mod tests;
