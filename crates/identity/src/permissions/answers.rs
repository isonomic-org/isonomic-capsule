// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The answers the agents host asks for: what a session holds, the check
//! for one use, and what a person chose to remember.

use std::sync::Arc;

use id_check::{Context, Decision, Request};
use id_core::PrincipalId;
use id_grants::Action;
use isonomic_proto::agents::kits::{Effect, GrantAnswer, HeldGrant, Remember, Scope};
use isonomic_proto::agents::{AppId, SessionId};

use super::once::Spent;
use super::{action_of, covers, same, Open, Permissions, SessionApproval};
use crate::resources::Resources;
use crate::world::CapsuleWorld;

/// What a check reads before it takes the permissions memory.
pub(super) struct Before {
    pub action: Action,
    pub resources: Arc<Resources>,
    pub now: u64,
}

/// Why a check's `approved` is set. Built only here and in the one-use
/// approvals' module, so nothing else sets it.
pub(super) enum Approved {
    No,
    /// "Allow for this chat": a session approval for exactly this use.
    ForThisChat,
    /// A signed one-use approval, verified and recorded as used.
    Once(Spent),
}

/// The check's context at `now`, approved as `why` says.
pub(super) fn context(now: u64, why: Approved) -> Context {
    let mut context = Context::at(now);
    context.approved = match why {
        Approved::No => false,
        Approved::ForThisChat => true,
        Approved::Once(spent) => spent.approves(),
    };
    context
}

pub(super) fn deny(scope: &Scope) -> GrantAnswer {
    GrantAnswer::Deny(format!("No permission covers {}.", scope.label))
}

impl Permissions {
    /// The action, the person's resources and the time, or `None` when
    /// there is no person or no such action: then nothing is allowed.
    pub(super) fn before(&self, effect: &Effect) -> Option<Before> {
        let inner = &self.0;
        let action = action_of(effect)?;
        let owner = inner.person.peek().ok()??;
        let resources = inner.resources(&owner).ok()?;
        let now = inner.person.now();
        Some(Before {
            action,
            resources,
            now,
        })
    }

    /// The identity check function's answer over `open`'s grants, with a
    /// session approval for exactly this use counted as approved.
    pub(super) fn judge(
        &self,
        open: &Open,
        before: &Before,
        principal: &PrincipalId,
        (app, session): (&AppId, &SessionId),
        effect: &Effect,
        scope: &Scope,
    ) -> GrantAnswer {
        let inner = &self.0;
        let approved = open.approvals.iter().any(|a| {
            a.session == *session
                && a.app == app.as_str()
                && a.effect == *effect
                && same(&a.scope, scope)
        });
        let world = CapsuleWorld {
            logs: inner.person.logs(),
            resources: &before.resources,
            revoked: &open.revoked,
        };
        let mut ask = false;
        let covering = open
            .grants
            .iter()
            .filter(|g| g.app == app.as_str() && g.effect == *effect && covers(&g.scope, scope));
        for held in covering {
            // A person approved exactly this use, for this session.
            let why = match approved {
                true => Approved::ForThisChat,
                false => Approved::No,
            };
            let request = Request {
                principal,
                action: &before.action,
                resource: &held.resource,
                proof: std::slice::from_ref(&held.grant),
                context: context(before.now, why),
            };
            match inner.permissions.chains.check(&request, &world) {
                Decision::Allow(_) => return GrantAnswer::Allow,
                Decision::Ask(_) => ask = true,
                Decision::Deny(_) => {}
            }
        }
        if ask {
            GrantAnswer::Ask
        } else {
            deny(scope)
        }
    }

    /// Which effects on which scopes a session can use at all: the app's
    /// standing grants, and the session's approvals that rest on one.
    pub fn held(&self, app: &AppId, session: &SessionId) -> Vec<HeldGrant> {
        let listed = self.with(|open| {
            // A grant recorded as revoked whose row could not be removed
            // is still listed for the person, and no session holds it.
            let revoked = &open.revoked;
            let standing = open
                .grants
                .iter()
                .filter(|g| g.app == app.as_str() && !revoked.contains(&g.grant.id()));
            let mut out: Vec<HeldGrant> = standing
                .clone()
                .map(|g| HeldGrant {
                    effect: g.effect.clone(),
                    scope: g.scope.clone(),
                    ask_first: g.ask_first,
                })
                .collect();
            for a in &open.approvals {
                let backed = standing
                    .clone()
                    .any(|g| g.effect == a.effect && covers(&g.scope, &a.scope));
                if a.session == *session && a.app == app.as_str() && backed {
                    out.push(HeldGrant {
                        effect: a.effect.clone(),
                        scope: a.scope.clone(),
                        ask_first: false,
                    });
                }
            }
            out
        });
        listed.unwrap_or_default()
    }

    /// Allow, ask, or deny with a reason: the identity check function's
    /// three answers, for `effect` on `scope`. Asked by the host to decide
    /// whether to ask; a kit's service asks [`Permissions::act`] at the
    /// moment it acts.
    pub fn check(
        &self,
        app: &AppId,
        session: &SessionId,
        effect: &Effect,
        scope: &Scope,
    ) -> GrantAnswer {
        let Some(before) = self.before(effect) else {
            return deny(scope);
        };
        let inner = &self.0;
        let answer = self.with(|open| {
            let Some(principal) = open.principal(inner, app.as_str()) else {
                return deny(scope);
            };
            self.judge(open, &before, &principal, (app, session), effect, scope)
        });
        answer.unwrap_or_else(|_| deny(scope))
    }

    /// A person approved with "this session" or "always"; the caller has
    /// verified the person's token. `Once` changes nothing here: that
    /// answer is a signed approval of one use ([`Permissions::approve_once`]).
    /// "Always" is the same grant issued again without "ask first", and is
    /// kept only where a grant on exactly that scope already stands: a
    /// scope covered by a grant on every scope of its kind (a site) is
    /// never remembered for longer than the session.
    pub fn remember(
        &self,
        app: &AppId,
        session: &SessionId,
        effect: &Effect,
        scope: &Scope,
        how: &Remember,
    ) {
        // The empty session id is no session's: the standing grants are
        // asked under it (`Permissions::standing`), so nothing is held
        // for it.
        if session.as_str().is_empty() {
            return;
        }
        let _ = self.open().map(|mut kept| {
            let open = kept.as_mut().expect("opened above");
            match how {
                // One approval per session, app, effect and scope, so
                // revoking it by id ends it.
                Remember::Session
                    if open.approvals.iter().any(|a| {
                        a.session == *session
                            && a.app == app.as_str()
                            && a.effect == *effect
                            && same(&a.scope, scope)
                    }) => {}
                Remember::Session => {
                    open.next_approval += 1;
                    open.approvals.push(SessionApproval {
                        n: open.next_approval,
                        session: session.clone(),
                        app: app.as_str().to_string(),
                        effect: effect.clone(),
                        scope: scope.clone(),
                    });
                }
                Remember::Always => {
                    let standing = open.grants.iter().find(|g| {
                        g.app == app.as_str() && g.effect == *effect && same(&g.scope, scope)
                    });
                    if let Some(on) = standing.map(|g| g.resource) {
                        let how = (false, true);
                        let _ = self.issue_in(open, app.as_str(), effect, scope, Some(on), how);
                    }
                }
                _ => {}
            }
        });
    }

    /// These sessions were purged: their approvals go with them, the
    /// one-use approvals not yet used too.
    pub fn forget(&self, sessions: &[SessionId]) {
        let _ = self.with(|open| {
            open.approvals.retain(|a| !sessions.contains(&a.session));
            open.minted.retain(|(s, _), _| !sessions.contains(s));
        });
    }
}
