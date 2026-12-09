// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! When an app counts as connected for client tool calls: while it holds
//! at least one live `sessions.subscribe`, the stream it reads its calls
//! on. A socket alone does not count, so an app that shares a connection
//! with others (a window running several apps over one connection) goes
//! once its own streams end, even while the connection stays open.

use std::sync::Arc;

use broker::agents::{AgentsAnswer, Starter};
use harness_core::AppId;
use harness_host::Host;
use harness_log::SessionStore;
use isonomic_proto::{Manifest, WireError};
use tokio::task::JoinHandle;

use crate::stop_gate::StopGate;
use crate::ConnectedApps;

/// One live stream of `app`, counted from its opening until it
/// is dropped: when the stream ends, is ended, or its connection closes.
pub(crate) struct Presence {
    apps: Arc<ConnectedApps>,
    host: Host,
    gate: Arc<StopGate>,
    /// The log, where an app's last stream ending looks up its calls.
    store: Arc<dyn SessionStore>,
    app: AppId,
}

impl Presence {
    /// `answer`, with an app's stream counted while it runs. Call it
    /// outside the gate's passage: the count passes the gate itself.
    pub(crate) async fn count(
        answer: Result<AgentsAnswer, WireError>,
        manifest: Option<&Manifest>,
        apps: &Arc<ConnectedApps>,
        host: &Host,
        gate: &Arc<StopGate>,
        store: &Arc<dyn SessionStore>,
    ) -> Result<AgentsAnswer, WireError> {
        match (answer, manifest) {
            (Ok(AgentsAnswer::Stream(start)), Some(m)) => {
                let app = AppId::from(m.id.as_str());
                apps.change(&app, true, host, gate, &**store).await;
                let presence = Self {
                    apps: apps.clone(),
                    host: host.clone(),
                    gate: gate.clone(),
                    store: store.clone(),
                    app,
                };
                Ok(AgentsAnswer::Stream(presence.hold(start)))
            }
            (answer, _) => answer,
        }
    }

    /// `start`, with this presence held for as long as the stream runs.
    /// Ending the returned task (the broker's unsubscribe) ends the
    /// stream too. A starter never started drops the presence with it.
    pub(crate) fn hold(self, start: Starter) -> Starter {
        Box::new(move |subscription, outbox| {
            let inner = Inner(start(subscription, outbox));
            tokio::spawn(async move {
                let _presence = self;
                let mut inner = inner;
                let _ = (&mut inner.0).await;
            })
        })
    }
}

/// Stops the stream's own task when the task holding it stops.
struct Inner(JoinHandle<()>);

impl Drop for Inner {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Drop for Presence {
    /// The stream ended: count it off, and tell the host when it was the
    /// app's last one and a call is waiting on it. Off the dropping task,
    /// as telling the host waits.
    fn drop(&mut self) {
        let (apps, host, gate) = (self.apps.clone(), self.host.clone(), self.gate.clone());
        let (store, app) = (self.store.clone(), self.app.clone());
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move { apps.change(&app, false, &host, &gate, &*store).await });
            }
            // No runtime to tell the host on: keep the count balanced.
            Err(_) => {
                apps.disconnect(&app);
            }
        }
    }
}
