// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading a connection's tools and calling them.

use std::sync::Arc;

use crate::rpc::{self, Failure, Session};
use crate::{lock, CallOutcome, Connection, Connections, State, ToolInfo};

impl Connections {
    /// The tools a connection offers (none until it is ready).
    pub fn tools(&self, id: &str) -> Result<Vec<ToolInfo>, String> {
        lock(&self.live)
            .iter()
            .find(|l| l.record.id == id)
            .map(|l| l.tools.clone())
            .ok_or_else(|| format!("There is no connection {id}."))
    }

    /// Every ready connection with its tools.
    pub fn ready(&self) -> Vec<(Connection, Vec<ToolInfo>)> {
        lock(&self.live)
            .iter()
            .filter(|l| l.state == State::Ready)
            .map(|l| (l.view(), l.tools.clone()))
            .collect()
    }

    /// Call `tool` on a ready connection with `arguments`, a JSON object.
    pub async fn call(
        &self,
        id: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<CallOutcome, String> {
        let session = {
            let live = lock(&self.live);
            let l = live
                .iter()
                .find(|l| l.record.id == id)
                .ok_or_else(|| format!("There is no connection {id}."))?;
            let session = l
                .session
                .clone()
                .ok_or_else(|| format!("{} is not connected.", l.record.name))?;
            if !l.tools.iter().any(|t| t.name == tool) {
                return Err(format!("{} has no tool {tool}.", l.record.name));
            }
            session
        };
        let called = session.call(tool, arguments).await;
        self.outcome(id, called)
    }

    /// A ready connection's name and session.
    pub(crate) fn ready_session(&self, id: &str) -> Result<(String, Arc<Session>), String> {
        let live = lock(&self.live);
        let l = live
            .iter()
            .find(|l| l.record.id == id)
            .ok_or_else(|| format!("There is no connection {id}."))?;
        let session = l
            .session
            .clone()
            .filter(|_| l.state == State::Ready)
            .ok_or_else(|| format!("{} is not connected.", l.record.name))?;
        Ok((l.record.name.clone(), session))
    }

    /// What a request on connection `id` gives its caller.
    pub(crate) fn outcome<T>(&self, id: &str, outcome: Result<T, Failure>) -> Result<T, String> {
        if outcome.is_ok() {
            self.answered(id);
        }
        outcome.map_err(|e| self.failed(id, e))
    }

    /// What a request that failed on connection `id` tells the caller,
    /// with the connection's state changed when the failure says to.
    fn failed(&self, id: &str, failure: Failure) -> String {
        match failure {
            Failure::SignIn(hint) => {
                self.set_state(id, State::NeedsSignIn, None, hint);
                "The connection needs a sign-in again.".into()
            }
            Failure::TokenRefused => {
                self.token_refused(id);
                rpc::TOKEN_REFUSED.into()
            }
            Failure::Failed(message) | Failure::Away(message) => message,
        }
    }

    /// The server refused the pasted token: it is not kept, and the
    /// connection fails saying so, until the person pastes a new one.
    fn token_refused(&self, id: &str) {
        let _ = self.vault.delete(&vault::names::connection_token(id));
        self.set_state(id, State::Failed, Some(rpc::TOKEN_REFUSED.into()), None);
    }
}
