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

use harness_core::PresetRef;
use harness_host::{Caller, Host};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use isonomic_proto::{Manifest, WireError};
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

/// Store `text` as a preset of `who`'s app. Text the app's latest version
/// of that preset already holds is that version: presets are kept over
/// restarts, so an app that stores its own at each start is not refused
/// for a version that is not higher.
pub(crate) async fn put(host: &Host, who: &Caller, text: String) -> Result<PresetRef, WireError> {
    if let Some(preset) = harness_preset::parse(&text).preset {
        crate::components::check_preset(&preset)?;
        if let Ok(stored) = host.get_preset(who, &preset.reference.id).await {
            if stored.owner.is_some() && stored.preset.is_some() && stored.text == text {
                return Ok(stored.reference);
            }
        }
    }
    let stored = host.put_preset(who, text).await;
    stored.map_err(crate::convert::error)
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
