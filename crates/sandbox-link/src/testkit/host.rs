// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A sandbox host whose sandboxes boot nothing and end when a test says.

use std::collections::HashMap;
use std::sync::Mutex;

use tokio::sync::Notify;

use crate::contract::{BoxFuture, SandboxError};
use crate::host::{Ended, SandboxHost, SandboxId, SandboxSpec};

/// A scripted host. Each start gives `sbx-1`, `sbx-2`, ...; a sandbox runs
/// until [`ScriptedHost::end`] or a stop ends it.
#[derive(Debug, Default)]
pub struct ScriptedHost {
    state: Mutex<State>,
    changed: Notify,
}

#[derive(Debug, Default)]
struct State {
    started: Vec<SandboxSpec>,
    /// Starts still to refuse.
    refuse: u32,
    /// Starts wait while this holds.
    held: bool,
    /// Every sandbox started, and how it ended once it has.
    ended: HashMap<SandboxId, Option<Ended>>,
    stopped: Vec<SandboxId>,
}

impl ScriptedHost {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Refuse the next `n` starts.
    pub fn refuse_next(&self, n: u32) {
        self.state().refuse = n;
    }

    /// Make starts wait until [`ScriptedHost::release_starts`].
    pub fn hold_starts(&self) {
        self.state().held = true;
    }

    /// Let held starts go on.
    pub fn release_starts(&self) {
        self.state().held = false;
        self.changed.notify_waiters();
    }

    /// End `id` on its own, for `reason`.
    pub fn end(&self, id: &SandboxId, reason: &str) {
        let ended = Ended {
            reason: reason.into(),
        };
        self.state().ended.insert(id.clone(), Some(ended));
        self.changed.notify_waiters();
    }

    /// Every spec a start was asked for, refused ones too.
    pub fn started(&self) -> Vec<SandboxSpec> {
        self.state().started.clone()
    }

    /// Every sandbox stopped through the host.
    pub fn stopped(&self) -> Vec<SandboxId> {
        self.state().stopped.clone()
    }

    /// The sandboxes that are up.
    pub fn live(&self) -> Vec<SandboxId> {
        let state = self.state();
        let mut live: Vec<SandboxId> = state
            .ended
            .iter()
            .filter(|(_, ended)| ended.is_none())
            .map(|(id, _)| id.clone())
            .collect();
        live.sort_by(|a, b| a.0.cmp(&b.0));
        live
    }
}

impl SandboxHost for ScriptedHost {
    fn name(&self) -> &'static str {
        "scripted"
    }

    fn start<'a>(
        &'a self,
        spec: &'a SandboxSpec,
    ) -> BoxFuture<'a, Result<SandboxId, SandboxError>> {
        Box::pin(async move {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if !self.state().held {
                    break;
                }
                changed.await;
            }
            let mut state = self.state();
            state.started.push(spec.clone());
            if state.refuse > 0 {
                state.refuse -= 1;
                return Err(SandboxError::Unavailable("the image would not boot".into()));
            }
            let id = SandboxId(format!("sbx-{}", state.started.len()));
            state.ended.insert(id.clone(), None);
            Ok(id)
        })
    }

    fn wait<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Ended> {
        Box::pin(async move {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if let Some(Some(ended)) = self.state().ended.get(id) {
                    return ended.clone();
                }
                changed.await;
            }
        })
    }

    fn stop<'a>(&'a self, id: &'a SandboxId) -> BoxFuture<'a, Result<(), SandboxError>> {
        Box::pin(async move {
            let mut state = self.state();
            state.stopped.push(id.clone());
            let stopped = Ended {
                reason: "stopped".into(),
            };
            state.ended.insert(id.clone(), Some(stopped));
            drop(state);
            self.changed.notify_waiters();
            Ok(())
        })
    }
}
