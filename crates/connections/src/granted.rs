// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A remote connection's sign-in as the token it sends: read from the
//! vault, refreshed shortly before it ends on the engine's clock and after
//! a refusal, and kept again. A refresh ahead that fails is tried again
//! only after a short wait on the clock, not before every request. A
//! refreshed grant (a refresh token the server rotated included) is
//! written to the vault before its new access token is sent; if it cannot
//! be written, the new token is not used. Nor is it written or used once
//! the connection is removed or signed in to again meanwhile (see
//! [`crate::kept`]).

use std::sync::{Arc, Mutex};

use capsule_core::clock::Clock;

use crate::kept::Kept;
use crate::rpc::BoxFuture;
use crate::{http, oauth, Vault};

/// How long before its end an access token is refreshed, in seconds.
pub const REFRESH_AHEAD: u64 = 60;

/// How long after a refresh ahead fails it is tried again, in seconds:
/// until then, requests go with the current token and the server decides.
pub const AHEAD_RETRY: i64 = 15;

pub(crate) struct Granted {
    pub vault: Arc<dyn Vault>,
    pub client: reqwest::Client,
    pub clock: Arc<dyn Clock>,
    pub kept: Arc<Kept>,
    /// The connection, and the generation of its sign-in the grant is.
    pub id: String,
    pub generation: Option<u64>,
    /// The vault name the grant is kept under.
    pub name: String,
    pub grant: tokio::sync::Mutex<oauth::Grant>,
    pub token: Mutex<String>,
    /// When the last refresh ahead failed, on the clock.
    pub ahead_failed: Mutex<Option<i64>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Granted {
    pub fn new(
        (vault, kept): (Arc<dyn Vault>, Arc<Kept>),
        client: reqwest::Client,
        clock: Arc<dyn Clock>,
        (id, generation, name): (String, Option<u64>, String),
        grant: oauth::Grant,
    ) -> Self {
        Self {
            vault,
            client,
            clock,
            kept,
            id,
            generation,
            name,
            token: Mutex::new(grant.access_token.clone()),
            ahead_failed: Mutex::new(None),
            grant: tokio::sync::Mutex::new(grant),
        }
    }

    /// Refresh, keep, then use. `only_if_due`: only when the token is
    /// about to end (checked again under the lock, so concurrent requests
    /// refresh once).
    async fn renew(&self, only_if_due: bool) -> bool {
        let mut grant = self.grant.lock().await;
        if only_if_due && !oauth::due(&grant, &*self.clock, REFRESH_AHEAD) {
            return true;
        }
        let mut fresh = grant.clone();
        if oauth::refresh(&self.client, &mut fresh, &*self.clock)
            .await
            .is_err()
        {
            return false;
        }
        let Ok(bytes) = serde_json::to_vec(&fresh) else {
            return false;
        };
        let write = || self.vault.set(&self.name, &bytes);
        if self.kept.refresh(&self.id, self.generation, write) != Ok(true) {
            return false;
        }
        *lock(&self.token) = fresh.access_token.clone();
        *grant = fresh;
        true
    }
}

impl http::Bearer for Granted {
    fn token(&self) -> Option<String> {
        Some(lock(&self.token).clone())
    }

    fn refresh(&self) -> BoxFuture<'_, bool> {
        Box::pin(self.renew(false))
    }

    fn ahead(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            // A failed refresh ahead leaves the current token: the server
            // decides, and a refusal refreshes again. It is not tried
            // again before every request, only once `AHEAD_RETRY` passes.
            let now = self.clock.now_unix();
            let last = *lock(&self.ahead_failed);
            if last.is_some_and(|at| now < at.saturating_add(AHEAD_RETRY)) {
                return;
            }
            let renewed = self.renew(true).await;
            *lock(&self.ahead_failed) = (!renewed).then_some(now);
        })
    }
}
