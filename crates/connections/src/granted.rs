// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A remote connection's sign-in as the token it sends: read from the
//! vault, refreshed shortly before it ends on the engine's clock and after
//! a refusal, and kept again. A refreshed grant (a refresh token the server
//! rotated included) is written to the vault before its new access token
//! is sent; if it cannot be written, the new token is not used.

use std::sync::{Arc, Mutex};

use capsule_core::clock::Clock;

use crate::rpc::BoxFuture;
use crate::{http, oauth, Vault};

/// How long before its end an access token is refreshed, in seconds.
pub const REFRESH_AHEAD: u64 = 60;

pub(crate) struct Granted {
    pub vault: Arc<dyn Vault>,
    pub client: reqwest::Client,
    pub clock: Arc<dyn Clock>,
    /// The vault name the grant is kept under.
    pub name: String,
    pub grant: tokio::sync::Mutex<oauth::Grant>,
    pub token: Mutex<String>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Granted {
    pub fn new(
        vault: Arc<dyn Vault>,
        client: reqwest::Client,
        clock: Arc<dyn Clock>,
        name: String,
        grant: oauth::Grant,
    ) -> Self {
        Self {
            vault,
            client,
            clock,
            name,
            token: Mutex::new(grant.access_token.clone()),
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
        if self.vault.set(&self.name, &bytes).is_err() {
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
            // decides, and a refusal refreshes again.
            let _ = self.renew(true).await;
        })
    }
}
