// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A service's state, kept and told: each change is written to the
//! registry, then published on the watch, as one step that runs to its end
//! even when the caller stops waiting for it. Changes are written and
//! published in the order they were asked for.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use capsule_core::ServiceState;

use crate::service::Shared;

/// Called on the blocking thread just before a state's registry row is
/// written, so a test can hold a change part way.
#[cfg(test)]
pub(crate) type WriteHook = Arc<dyn Fn() + Send + Sync>;

impl Shared {
    /// Callers hold the control lock, so the row is written and synced on
    /// a blocking thread: the runtime thread is never held up by the disk.
    ///
    /// The write and the publish run in a task of their own, which takes
    /// the turn of state changes first: a caller dropped while the row is
    /// being written leaves the change to finish, published, before the
    /// next one starts. A caller dropped while it still waits for the turn
    /// changes nothing.
    pub(crate) async fn set_state(&self, state: ServiceState) {
        let turn = Arc::clone(&self.state_turn).lock_owned().await;
        let registry = self.registry.clone();
        let name = self.config.name.clone();
        let logs = Arc::clone(&self.logs);
        let tx = self.state_tx.clone();
        #[cfg(test)]
        let hook = self
            .write_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let change = tokio::spawn(async move {
            let _turn = turn;
            // Registry first, watch second: anyone woken by the watch must
            // never observe a stale registry row.
            if let Some(registry) = registry {
                let written = tokio::task::spawn_blocking(move || {
                    #[cfg(test)]
                    if let Some(hook) = hook {
                        hook();
                    }
                    if state == ServiceState::Healthy {
                        registry.record_healthy(&name)
                    } else {
                        registry.record_state(&name, state.as_str())
                    }
                })
                .await;
                let result = match written {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(lost) => Err(lost.to_string()),
                };
                if let Err(error) = result {
                    logs.append(&format!("registry write failed: {error}"));
                }
            }
            tx.send_replace(state);
        });
        if let Err(lost) = change.await {
            self.logs.append(&format!("state change lost: {lost}"));
        }
    }

    pub(crate) fn note_restart(&self) {
        self.restart_total.fetch_add(1, Ordering::SeqCst);
        if let Some(registry) = &self.registry {
            if let Err(error) = registry.record_restart(&self.config.name) {
                self.logs.append(&format!("registry write failed: {error}"));
            }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "state_tests.rs"]
mod tests;
