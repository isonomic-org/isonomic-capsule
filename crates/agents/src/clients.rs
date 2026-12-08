// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Client tools: tools an app registers on its session and runs itself.
//! The host writes each call to the session's log, which the app reads on
//! its subscription, and resolves it with the app's `tools.result`. What
//! the engine adds is who is connected: an app counts as connected while
//! at least one broker connection it has called on is open.

use std::collections::HashMap;
use std::sync::Mutex;

use harness_core::future::{ready, BoxFuture};
use harness_core::{AppId, SessionId, ToolCall};
use harness_host::{ChannelError, ClientToolChannel, Host};

use crate::stop_gate::StopGate;

/// The apps with a live broker connection, and how many each has.
#[derive(Debug, Default)]
pub struct ConnectedApps {
    open: Mutex<HashMap<AppId, usize>>,
    /// Held from a count's change until the host has been told, so the
    /// host hears an app go and come back in the order it happened.
    order: tokio::sync::Mutex<()>,
}

impl ConnectedApps {
    /// A connection of `app` opened (`coming`) or closed; tell `host` when
    /// that brings the app back or leaves it gone. Counted even while the
    /// engine stops, so the counts stay balanced; only the host is spared.
    pub(crate) async fn change(&self, app: &AppId, coming: bool, host: &Host, gate: &StopGate) {
        let _order = self.order.lock().await;
        let news = match coming {
            true => self.connect(app),
            false => self.disconnect(app),
        };
        if !news {
            return;
        }
        if let Some(_passage) = gate.enter().await {
            match coming {
                true => host.client_connected(app).await,
                false => host.client_disconnected(app).await,
            }
        }
    }

    /// One more connection of `app`. True when it is the first, so the
    /// app has just come back.
    pub fn connect(&self, app: &AppId) -> bool {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let count = open.entry(app.clone()).or_default();
        *count += 1;
        *count == 1
    }

    /// One connection of `app` closed. True when it was the last, so the
    /// app is gone. A close with no open connection changes nothing.
    pub fn disconnect(&self, app: &AppId) -> bool {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        match open.get_mut(app) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => {
                open.remove(app);
                true
            }
            None => false,
        }
    }
}

impl ClientToolChannel for ConnectedApps {
    /// The call is already in the session's log, where the app reads it;
    /// handing it over only needs the app to be there.
    fn invoke(
        &self,
        app: &AppId,
        _: &SessionId,
        _: &ToolCall,
    ) -> BoxFuture<'static, Result<(), ChannelError>> {
        match self.is_connected(app) {
            true => ready(Ok(())),
            false => ready(Err(ChannelError("the app is not connected".into()))),
        }
    }

    fn is_connected(&self, app: &AppId) -> bool {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        open.contains_key(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_connected_until_its_last_connection_closes() {
        let apps = ConnectedApps::default();
        let notes = AppId::from("com.isonomic.notes");
        assert!(!apps.is_connected(&notes));
        assert!(apps.connect(&notes), "the first connection brings it back");
        assert!(!apps.connect(&notes), "a second one is not news");
        assert!(apps.is_connected(&notes));
        assert!(!apps.disconnect(&notes), "one connection is still open");
        assert!(apps.is_connected(&notes));
        assert!(apps.disconnect(&notes), "the last one closed");
        assert!(!apps.is_connected(&notes));
        assert!(!apps.disconnect(&notes), "closing again changes nothing");
        assert!(!apps.is_connected(&notes));
    }
}
