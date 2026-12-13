// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The apps that have called on one connection: each counts toward its
//! connection limit until the connection closes, however it ends.

use std::collections::HashSet;
use std::sync::Arc;

use isonomic_proto::{ErrorCode, WireError};

use crate::limits::Shared;

pub(super) struct AppsHere {
    apps: HashSet<String>,
    shared: Arc<Shared>,
}

impl AppsHere {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self {
            apps: HashSet::new(),
            shared,
        }
    }

    /// Count `app` on this connection the first time it calls here. Refused
    /// when the app already has its most connections elsewhere.
    pub(super) fn arrive(&mut self, app: &str) -> Result<(), WireError> {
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
        Ok(())
    }

    /// The connection has ended.
    pub(super) fn release(mut self) {
        for app in std::mem::take(&mut self.apps) {
            self.shared.leave_app(&app);
        }
    }
}

/// If the connection ends by a panic, the apps leave all the same.
impl Drop for AppsHere {
    fn drop(&mut self) {
        for app in std::mem::take(&mut self.apps) {
            self.shared.leave_app(&app);
        }
    }
}
