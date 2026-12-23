// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `approvals.decide`, with the person's "allow once" answer to an "ask
//! first" grant made into a signed one-use approval
//! (`identity::permissions::Permissions::approve_once`).
//!
//! What the person answers is read from the pending approval before the
//! decision is given: once decided, the host no longer lists it. The
//! approval is signed and held for the call before the host takes the
//! decision, so it is there when the call runs. It is kept once the host
//! has verified the person's user-action token, and withdrawn, by its own
//! id, when the host refuses the decision (no verified token, an approval
//! already decided): another answer to the same call keeps its own. Only an allow that is remembered for no longer than
//! once is signed: "this session" and "always" go to the grants, as
//! before.

use harness_core::access::grant_effect;
use harness_core::{ApprovalId, CallId, Decision, Remember, SessionId};
use harness_host::{Caller, DecisionInput, Host, UserActionToken};
use identity::permissions::Permissions;
use isonomic_proto::agents::DecideApproval;
use isonomic_proto::{Reply, WireError};

use crate::convert;

/// Decide `d` for `who`, with an "allow once" signed for its call.
pub(crate) async fn decide(
    host: &Host,
    approvals: Option<&Permissions>,
    who: &Caller,
    d: DecideApproval,
) -> Result<Reply, WireError> {
    let token = d.user_action.map(|t| UserActionToken(t.into_string()));
    let decision = convert::decision(d.decision);
    let (session, id) = (d.session, d.approval);
    let held = match approvals {
        Some(p) => {
            once(
                host,
                p,
                who,
                (&session, &id),
                &decision,
                d.remember.as_ref(),
            )
            .await
        }
        None => None,
    };
    let decided = host
        .decide_approval(who, &session, &id, decision, d.remember, token)
        .await;
    if let (Err(_), Some(p), Some((call, signed))) = (&decided, approvals, held) {
        p.withdraw_once(&session, &call, &signed);
    }
    decided.map(|()| Reply::Done {}).map_err(convert::error)
}

/// Sign the approval of the one use `decision` allows, when it is an
/// allow for once of a kit call under an "ask first" grant: the call it
/// was held for, and the approval's id.
async fn once(
    host: &Host,
    p: &Permissions,
    who: &Caller,
    (session, id): (&SessionId, &ApprovalId),
    decision: &DecisionInput,
    remember: Option<&Remember>,
) -> Option<(CallId, identity::approvals::ApprovalId)> {
    if harness_policy::interpret(decision).0 != Decision::Allow {
        return None;
    }
    let listed = host.list_approvals(who).await.ok()?;
    let pending = listed
        .into_iter()
        .find(|a| a.session == *session && a.request.approval == *id)?;
    let request = pending.request;
    // Held to what the request offers, as the host holds it.
    let limit = request.remember.unwrap_or(Remember::Once);
    if remember.is_some_and(|r| r.clone().at_most(&limit).rank() > 0) {
        return None;
    }
    let scope = request.scope?;
    let effect = grant_effect(Some(&scope.kind), &request.effects)?;
    let call = request.call?;
    match p.approve_once(&pending.owner, session, &effect, &scope, &call) {
        Ok(Some(signed)) => Some((call, signed)),
        Ok(None) => None,
        Err(e) => {
            capsule_core::log::line(&format!("agents: an allow once was not signed: {e}"));
            None
        }
    }
}
