// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! "Allow once": the person's answer to an "ask first" grant as a signed
//! approval of exactly one use (`id_grants::Approval`).
//!
//! When the person allows a call once, with a verified user-action token,
//! [`Permissions::approve_once`] signs an approval with the person's key:
//! the person, the app, the act, the resource of the grant that asks
//! first, that grant as the chain's last link, valid for
//! [`ONCE_FOR_SECS`] by the engine's clock. It is held in memory by
//! session and call, so a restart forgets it and the person is asked
//! again.
//!
//! A kit's service calls [`Permissions::act`] at the moment it acts. A
//! check that allows needs no approval; a deny is never rescued by one.
//! On ask, the approval for that call is taken (it is for that one use,
//! whatever happens next) and given to [`spend`]: `verify_approval`, then
//! the record of used approvals, as one function whose [`Spent`] is the
//! only way to approve a one-use check. So nothing acts on an approval
//! that is not recorded as used first (persist, then act).
//!
//! The engine both signs and checks these approvals. They bind an
//! approval to its exact act and resource, expire, cannot be used twice
//! and leave a record; they give no protection against a compromised
//! engine, which holds the key that signs them.
//!
//! Lock order: the permissions memory, then the approved apps' store,
//! then the record of used approvals.

use id_check::{verify_approval, ApprovalError, Decision, Request, World};
use id_core::{PrincipalId, Timestamp};
use id_grants::{Approval, ApprovalId, SignedApproval};
use isonomic_proto::agents::kits::{Effect, GrantAnswer, Scope};
use isonomic_proto::agents::{AppId, CallId, SessionId};

use super::answers::{context, deny, Approved, Before};
use super::{covers, same, Open, Permissions, Point};
use crate::approvals::{Refused, UsedApprovals};
use crate::person::IdentityError;
use crate::world::CapsuleWorld;
use crate::Inner;

/// How long an "allow once" approval is good for: long enough for the
/// call to run once the person has answered.
pub const ONCE_FOR_SECS: u64 = 5 * 60;

/// One "allow once" answer, not yet used.
pub(super) struct Minted {
    app: String,
    effect: Effect,
    scope: Scope,
    approval: SignedApproval,
}

#[cfg(test)]
impl Minted {
    pub(super) fn approval_for_tests(&self) -> &SignedApproval {
        &self.approval
    }
}

/// One approval verified and recorded as used. Only [`spend`] makes one.
pub(super) struct Spent {
    id: ApprovalId,
}

impl Spent {
    /// A spent approval approves its one use.
    pub(super) fn approves(&self) -> bool {
        let _ = self.id;
        true
    }
}

/// Why an approval was not spent.
#[derive(Debug)]
pub(super) enum NotSpent {
    /// `verify_approval` refused it.
    Approval(ApprovalError),
    /// The record refused it: a second use, or it could not be written.
    Record(Refused),
}

impl std::fmt::Display for NotSpent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotSpent::Approval(e) => write!(f, "{e}"),
            NotSpent::Record(e) => write!(f, "{e}"),
        }
    }
}

/// Verify `approval` for `request`, then record it as used, until it or
/// the chain expires, whichever is first. The one way to a [`Spent`].
pub(super) fn spend(
    request: &Request<'_>,
    approval: &SignedApproval,
    world: &dyn World,
    used: &UsedApprovals,
) -> Result<Spent, NotSpent> {
    let id = verify_approval(request, approval, world, used).map_err(NotSpent::Approval)?;
    let mut until: Timestamp = approval.approval().expires;
    for link in request.proof {
        if let Some(chain) = link.grant().expires {
            until = until.min(chain);
        }
    }
    used.record(&id, until).map_err(NotSpent::Record)?;
    Ok(Spent { id })
}

impl Open {
    /// The record of used approvals, opened the first time; `None` while
    /// it cannot be, and then no approval is acted on.
    pub(super) fn used(&mut self, inner: &Inner) -> Option<UsedApprovals> {
        if self.used.is_none() {
            let db = inner.person.root().join("registry.db");
            match UsedApprovals::open(&db, inner.person.clock()) {
                Ok(used) => self.used = Some(used),
                Err(e) => capsule_core::log::line(&format!(
                    "identity: used approvals cannot be opened, so none is acted on: {e}"
                )),
            }
        }
        self.used.clone()
    }
}

impl Permissions {
    /// The person allowed `call` of `session` once, for `effect` on
    /// `scope`; the caller verifies the person's token. Signs the approval
    /// of that one use and holds it for the call. `Ok(false)` when no
    /// grant asks first for this use, so there is nothing to approve.
    pub fn approve_once(
        &self,
        app: &AppId,
        session: &SessionId,
        effect: &Effect,
        scope: &Scope,
        call: &CallId,
    ) -> Result<bool, IdentityError> {
        let Some(before) = self.before(effect) else {
            return Ok(false);
        };
        let inner = &self.0;
        let (person, signer) = inner.person.signer()?;
        let mut kept = self.open()?;
        let open = kept.as_mut().expect("opened above");
        let Some(principal) = open.principal(inner, app.as_str()) else {
            return Ok(false);
        };
        let world = CapsuleWorld {
            logs: inner.person.logs(),
            resources: &before.resources,
            revoked: &open.revoked,
        };
        // The standing grant that asks first for exactly this use.
        let asking = open.grants.iter().find(|g| {
            let request = Request {
                principal: &principal,
                action: &before.action,
                resource: &g.resource,
                proof: std::slice::from_ref(&g.grant),
                context: context(before.now, Approved::No),
            };
            g.app == app.as_str()
                && g.effect == *effect
                && covers(&g.scope, scope)
                && matches!(
                    inner.permissions.chains.check(&request, &world),
                    Decision::Ask(_)
                )
        });
        let Some(held) = asking else {
            return Ok(false);
        };
        let approval = Approval::new(
            person,
            principal,
            before.action.clone(),
            held.resource,
            held.grant.id(),
            before.now + ONCE_FOR_SECS,
        );
        let approval = approval
            .sign(&signer)
            .map_err(|e| IdentityError::KeyStore(format!("{e:?}")))?;
        let minted = Minted {
            app: app.as_str().to_string(),
            effect: effect.clone(),
            scope: scope.clone(),
            approval,
        };
        open.minted
            .retain(|_, m| m.approval.approval().expires > before.now);
        open.minted.insert((session.clone(), call.clone()), minted);
        Ok(true)
    }

    /// The answer to `call` was not taken: its approval goes unused.
    pub fn withdraw_once(&self, session: &SessionId, call: &CallId) {
        let _ = self.with(|open| open.minted.remove(&(session.clone(), call.clone())));
    }

    /// Allow, ask or deny, at the moment a kit's service acts on `call`:
    /// the check, and on ask, the call's "allow once" approval, verified
    /// and recorded as used before the check is made again with it.
    pub fn act(
        &self,
        app: &AppId,
        session: &SessionId,
        effect: &Effect,
        scope: &Scope,
        call: &CallId,
    ) -> GrantAnswer {
        self.at(Point::Acting);
        let Some(before) = self.before(effect) else {
            self.withdraw_once(session, call);
            return deny(scope);
        };
        let inner = &self.0;
        let answer = self.with(|open| {
            // For this one use, whatever the answer.
            let minted = open.minted.remove(&(session.clone(), call.clone()));
            let Some(principal) = open.principal(inner, app.as_str()) else {
                return deny(scope);
            };
            // Allowed needs no approval; denied is never rescued by one.
            match self.judge(open, &before, &principal, (app, session), effect, scope) {
                GrantAnswer::Ask => {}
                answer => return answer,
            }
            let minted = minted
                .filter(|m| m.app == app.as_str() && m.effect == *effect && same(&m.scope, scope));
            match minted {
                Some(m) => self.once(open, &before, &principal, (app, effect, scope), &m.approval),
                None => GrantAnswer::Ask,
            }
        });
        answer.unwrap_or_else(|_| deny(scope))
    }

    /// `approval` for one use of `effect` on `scope`: spent, then the
    /// check again with it. Any approval that cannot be spent asks again.
    pub(super) fn once(
        &self,
        open: &mut Open,
        before: &Before,
        principal: &PrincipalId,
        (app, effect, scope): (&AppId, &Effect, &Scope),
        approval: &SignedApproval,
    ) -> GrantAnswer {
        let inner = &self.0;
        let Some(used) = open.used(inner) else {
            return GrantAnswer::Ask;
        };
        let leaf = approval.approval().leaf;
        let held = open.grants.iter().find(|g| {
            g.grant.id() == leaf
                && g.app == app.as_str()
                && g.effect == *effect
                && covers(&g.scope, scope)
        });
        let Some(held) = held else {
            return GrantAnswer::Ask;
        };
        let world = CapsuleWorld {
            logs: inner.person.logs(),
            resources: &before.resources,
            revoked: &open.revoked,
        };
        let request = |why| Request {
            principal,
            action: &before.action,
            resource: &held.resource,
            proof: std::slice::from_ref(&held.grant),
            context: context(before.now, why),
        };
        let spent = match spend(&request(Approved::No), approval, &world, &used) {
            Ok(spent) => spent,
            Err(why) => {
                capsule_core::log::line(&format!("identity: an approval was not used: {why}"));
                return GrantAnswer::Ask;
            }
        };
        self.at(Point::Spent);
        match inner
            .permissions
            .chains
            .check(&request(Approved::Once(spent)), &world)
        {
            Decision::Allow(_) => GrantAnswer::Allow,
            Decision::Ask(_) => GrantAnswer::Ask,
            Decision::Deny(_) => deny(scope),
        }
    }
}
