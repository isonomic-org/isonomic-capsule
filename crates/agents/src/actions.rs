// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The window's calls that mint a person's user-action token: for an
//! approval, an open question, an ask card's answer or an action on a shown
//! component. `proto::auth` lets only the shell make them.

use harness_host::user_actions::Target;
use harness_host::{AppKind, Caller, UserActionToken};
use isonomic_proto::agents::{CallTarget, UserActionToken as Sent};
use isonomic_proto::usage::check_project;
use isonomic_proto::{Call, ErrorCode, Reply, WireError};

use crate::scopes::EngineScopes;

/// Refuse a project `sessions.create` may not carry. It is not counted yet.
pub(crate) fn check_create(project: Option<&str>) -> Result<(), WireError> {
    project.map_or(Ok(()), check_project)
}

/// The token a call carries, as the host takes it.
pub(crate) fn token(sent: Option<Sent>) -> Option<UserActionToken> {
    sent.map(|t| UserActionToken(t.into_string()))
}

/// Mint the token `call` asks for, for the app it names or for the shell.
pub(crate) fn mint(scopes: Option<&EngineScopes>, call: Call) -> Result<Reply, WireError> {
    let unsupported = || {
        let message = "user actions are not minted here";
        WireError::new(ErrorCode::Unsupported, message)
    };
    let scopes = scopes.ok_or_else(unsupported)?;
    let (app, session, target) = match call {
        Call::ApprovalsUserAction(m) => (m.app, m.session, Target::Approval(m.approval)),
        Call::QuestionsUserAction(m) => (m.app, m.session, Target::Question(m.question)),
        Call::CallsUserAction(m) => {
            let target = match m.target {
                CallTarget::Result => Target::Result(m.call),
                CallTarget::Action => Target::Action(m.call),
            };
            (m.app, m.session, target)
        }
        _ => return Err(unsupported()),
    };
    let decider = match &app {
        None => Caller::shell(),
        Some(app) => Caller::app(app.as_str(), AppKind::FirstParty),
    };
    let token = scopes
        .mint(&decider, &session, target)
        .map_err(|e| WireError::new(ErrorCode::Internal, e.to_string()))?;
    Ok(Reply::UserAction {
        token: Sent::new(token.0),
    })
}
