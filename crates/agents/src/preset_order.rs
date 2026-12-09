// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One app's preset changes and session creations, one at a time.
//!
//! `sessions.create` checks every model a preset names against the app's
//! manifest, then the host creates the session from the preset's latest
//! version. Were the app to store a new version in between, the session
//! would run on models nobody checked. So an app's `presets.put` and
//! `sessions.create` take turns: the check and the creation see the same
//! version. Other apps, and the shell, are not held up.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::OwnedMutexGuard;

/// Each caller's turn, by app id (the shell is one caller too).
#[derive(Default)]
pub(crate) struct PresetOrder {
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl PresetOrder {
    /// Wait for `app`'s turn (`None` is the shell); it lasts until the
    /// guard is dropped.
    pub(crate) async fn hold(&self, app: Option<&str>) -> OwnedMutexGuard<()> {
        let turn = {
            let mut turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
            Arc::clone(turns.entry(app.unwrap_or("").to_string()).or_default())
        };
        turn.lock_owned().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_apps_turns_come_one_at_a_time_and_others_go_on() {
        let order = Arc::new(PresetOrder::default());
        let first = order.hold(Some("com.isonomic.chat")).await;
        let waiting = {
            let order = Arc::clone(&order);
            tokio::spawn(async move {
                let _turn = order.hold(Some("com.isonomic.chat")).await;
            })
        };
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert!(!waiting.is_finished(), "a second turn ran during the first");
        // Another app, and the shell, are not held up.
        let _other = order.hold(Some("com.isonomic.notes")).await;
        let _shell = order.hold(None).await;
        drop(first);
        waiting.await.unwrap();
    }
}
