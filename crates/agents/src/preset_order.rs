// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One app's preset changes and session creations, one at a time.
//!
//! `sessions.create` checks every model a preset names against the app's
//! manifest, then the host creates the session from the preset's latest
//! version. Were the app to store a new version in between, the session
//! would run on models nobody checked. So an app's `presets.put` and
//! `sessions.create` take turns: the check and the creation see the same
//! version. Other apps, and the shell (whose presets are the engine's own
//! and checked by nobody), are not held up.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use isonomic_proto::Manifest;
use tokio::sync::OwnedMutexGuard;

/// Each caller's turn, by app id (the shell is one caller too).
#[derive(Default)]
pub(crate) struct PresetOrder {
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl PresetOrder {
    /// Wait for the app's turn; it lasts until the guard is dropped. The
    /// shell (no manifest) takes none.
    pub(crate) async fn hold(&self, manifest: Option<&Manifest>) -> Option<OwnedMutexGuard<()>> {
        let app = manifest?.id.clone();
        let turn = {
            let mut turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
            Arc::clone(turns.entry(app).or_default())
        };
        Some(turn.lock_owned().await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str) -> Manifest {
        Manifest {
            id: id.into(),
            name: id.into(),
            version: "0.1.0".into(),
            icon: "sparkle".into(),
            capabilities: Default::default(),
            schemas: vec![],
        }
    }

    #[tokio::test]
    async fn an_apps_turns_come_one_at_a_time_and_others_go_on() {
        let order = Arc::new(PresetOrder::default());
        let (chat, notes) = (app("com.isonomic.chat"), app("com.isonomic.notes"));
        let first = order.hold(Some(&chat)).await;
        let waiting = {
            let (order, chat) = (Arc::clone(&order), chat.clone());
            tokio::spawn(async move {
                let _turn = order.hold(Some(&chat)).await;
            })
        };
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert!(!waiting.is_finished(), "a second turn ran during the first");
        // Another app is not held up, and the shell takes no turn.
        let _other = order.hold(Some(&notes)).await;
        assert!(order.hold(None).await.is_none());
        drop(first);
        waiting.await.unwrap();
    }
}
