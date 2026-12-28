// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `system.subscribe`'s feed: service status changes, each connection's
//! changes, the account's, the backup's, the wallet's and each turn of
//! "Only this device" (`remote_state`), forwarded to one subscriber.
//!
//! Listening and forwarding are two steps. The feed listens before the
//! snapshot is taken, so no change falls between the two, and forwards
//! only once the `subscribed` reply is queued, so no event arrives before
//! its reply.

use std::sync::Arc;

use isonomic_proto::account::AccountChange;
use isonomic_proto::backup::Backup;
use isonomic_proto::connections::Connection;
use isonomic_proto::wallet::WalletChange;
use isonomic_proto::{Event, ServerMessage, ServiceStatus};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::{Services, System};

/// A feed that is listening and not yet forwarding.
pub(crate) struct StatusFeed {
    system: Arc<dyn System>,
    changes: broadcast::Receiver<ServiceStatus>,
    connections: Option<broadcast::Receiver<Connection>>,
    account: Option<broadcast::Receiver<AccountChange>>,
    /// The remote switch, and the state the subscriber last heard of.
    remote: Option<(watch::Receiver<bool>, bool)>,
    backup: Option<broadcast::Receiver<Backup>>,
    wallet: Option<broadcast::Receiver<WalletChange>>,
}

/// The next change `from` hears; none ever once its sender is gone.
async fn heard<T: Clone>(from: &mut Option<broadcast::Receiver<T>>) -> Result<T, RecvError> {
    match from.as_mut() {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// The switch's next turn away from `last`; none ever once it is gone.
async fn turned(from: &mut Option<(watch::Receiver<bool>, bool)>) -> Option<bool> {
    let Some((rx, last)) = from.as_mut() else {
        return std::future::pending().await;
    };
    loop {
        if rx.changed().await.is_err() {
            return None;
        }
        let on = *rx.borrow_and_update();
        if on != *last {
            *last = on;
            return Some(on);
        }
    }
}

impl StatusFeed {
    /// Start listening: every change from now on is kept for the subscriber.
    pub(crate) fn listen(system: Arc<dyn System>, services: &Services) -> Self {
        let changes = system.changes();
        Self {
            system,
            changes,
            connections: services.connections.changes(),
            account: services.account.changes(),
            remote: services.models.remote_state().map(|mut rx| {
                let on = *rx.borrow_and_update();
                (rx, on)
            }),
            backup: services.backup.changes(),
            wallet: services.wallet.changes(),
        }
    }

    /// Forward what was heard since [`listen`](Self::listen), and every
    /// later change, until either side goes away.
    pub(crate) fn start(self, subscription: u64, outbox: crate::Outbox) -> JoinHandle<()> {
        let Self {
            system,
            mut changes,
            mut connections,
            mut account,
            mut remote,
            mut backup,
            mut wallet,
        } = self;
        tokio::spawn(async move {
            loop {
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
                    change = heard(&mut connections) => match change {
                        Ok(connection) => vec![Event::Connection(connection)],
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => {
                            connections = None;
                            continue;
                        }
                    },
                    change = heard(&mut account) => match change {
                        Ok(change) => vec![Event::AccountChange(Box::new(change))],
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => {
                            account = None;
                            continue;
                        }
                    },
                    turn = turned(&mut remote) => match turn {
                        Some(on) => vec![Event::RemoteState { on }],
                        None => {
                            remote = None;
                            continue;
                        }
                    },
                    change = heard(&mut backup) => match change {
                        Ok(change) => vec![Event::BackupChange(Box::new(change))],
                        // Each change is the whole backup: the next one is enough.
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => {
                            backup = None;
                            continue;
                        }
                    },
                    change = heard(&mut wallet) => match change {
                        Ok(change) => vec![Event::WalletChange(change)],
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => {
                            wallet = None;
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
