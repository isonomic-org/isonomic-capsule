// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `system.subscribe`'s feed: service status changes and each connection's
//! changes, forwarded to one subscriber.
//!
//! Listening and forwarding are two steps. The feed listens before the
//! snapshot is taken, so no change falls between the two, and forwards
//! only once the `subscribed` reply is queued, so no event arrives before
//! its reply.

use std::sync::Arc;

use isonomic_proto::connections::Connection;
use isonomic_proto::{Event, ServerMessage, ServiceStatus};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::System;

/// A feed that is listening and not yet forwarding.
pub(crate) struct StatusFeed {
    system: Arc<dyn System>,
    changes: broadcast::Receiver<ServiceStatus>,
    connections: Option<broadcast::Receiver<Connection>>,
}

impl StatusFeed {
    /// Start listening: every change from now on is kept for the subscriber.
    pub(crate) fn listen(
        system: Arc<dyn System>,
        connections: Option<broadcast::Receiver<Connection>>,
    ) -> Self {
        let changes = system.changes();
        Self {
            system,
            changes,
            connections,
        }
    }

    /// Forward what was heard since [`listen`](Self::listen), and every
    /// later change, until either side goes away.
    pub(crate) fn start(
        self,
        subscription: u64,
        outbox: mpsc::Sender<ServerMessage>,
    ) -> JoinHandle<()> {
        let Self {
            system,
            mut changes,
            mut connections,
        } = self;
        tokio::spawn(async move {
            loop {
                let next = async {
                    match connections.as_mut() {
                        Some(rx) => Some(rx.recv().await),
                        None => std::future::pending().await,
                    }
                };
                let events = tokio::select! {
                    status = changes.recv() => match status {
                        Ok(status) => vec![Event::ServiceStatus(status)],
                        // The subscriber fell behind: resend everything so it converges.
                        Err(RecvError::Lagged(_)) => system
                            .status()
                            .services
                            .into_iter()
                            .map(Event::ServiceStatus)
                            .collect(),
                        Err(RecvError::Closed) => return,
                    },
                    Some(change) = next => match change {
                        Ok(connection) => vec![Event::Connection(connection)],
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => {
                            connections = None;
                            continue;
                        }
                    },
                };
                for event in events {
                    let event = ServerMessage::Event {
                        subscription,
                        event,
                    };
                    if outbox.send(event).await.is_err() {
                        return;
                    }
                }
            }
        })
    }
}
