// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The apps that have called on one connection: each counts as connected
//! for client tool calls, and toward its connection limit, until the
//! connection closes, however it ends.

use std::collections::HashSet;
use std::sync::Arc;

use isonomic_proto::{ErrorCode, WireError};

use crate::limits::Shared;
use crate::Services;

pub(super) struct AppsHere {
    apps: HashSet<String>,
    services: Arc<Services>,
    shared: Arc<Shared>,
}

impl AppsHere {
    pub(super) fn new(services: Arc<Services>, shared: Arc<Shared>) -> Self {
        Self {
            apps: HashSet::new(),
            services,
            shared,
        }
    }

    /// Count `app` on this connection the first time it calls here. Refused
    /// when the app already has its most connections elsewhere.
    pub(super) async fn arrive(&mut self, app: &str) -> Result<(), WireError> {
        if self.apps.contains(app) {
            return Ok(());
        }
        if !self.shared.join_app(app) {
            let most = self.shared.limits.connections_per_app;
            return Err(WireError::new(
                ErrorCode::TooLarge,
                format!("{app} may have at most {most} connections open at once"),
            ));
        }
        self.apps.insert(app.to_string());
        self.services.agents.connected(app).await;
        Ok(())
    }

    /// The connection has ended.
    pub(super) async fn release(mut self) {
        for app in std::mem::take(&mut self.apps) {
            self.shared.leave_app(&app);
            self.services.agents.disconnected(&app).await;
        }
    }
}

/// If the connection ends by a panic, the release runs on its own task.
impl Drop for AppsHere {
    fn drop(&mut self) {
        let apps = std::mem::take(&mut self.apps);
        if apps.is_empty() {
            return;
        }
        for app in &apps {
            self.shared.leave_app(app);
        }
        let services = Arc::clone(&self.services);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                for app in apps {
                    services.agents.disconnected(&app).await;
                }
            });
        }
    }
}
