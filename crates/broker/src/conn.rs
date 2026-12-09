// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One client connection: version negotiation, then requests in, responses
//! and events out. A single writer task owns the socket's write half, so
//! frames never interleave.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use isonomic_proto::auth::{authorize, Caller, Interface};
use isonomic_proto::io::read_frame;
use isonomic_proto::lenient::{decode_client, FromClient};
use isonomic_proto::{
    negotiate, Call, ClientMessage, ErrorCode, Outcome, Reply, ServerMessage, Token, WireError,
};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::agents::{AgentsAnswer, Starter};
use crate::models::{ModelsAnswer, StreamStarter};
use crate::sql::Answer;
use crate::status_feed::StatusFeed;
use crate::writer::{error, write_loop};
use crate::{Services, System, ENGINE_VERSIONS};

const DEFAULT_LOG_LINES: usize = 50;

/// A connection's open subscriptions: each one's forwarding task and the
/// token that opened it.
type Subscriptions = HashMap<u64, (JoinHandle<()>, Option<Token>)>;

/// Drop every subscription whose task has ended, and its cancel signal, so
/// a long-lived connection does not keep one entry per stream it ever ran.
fn forget_finished(
    subscriptions: &mut Subscriptions,
    cancels: &mut HashMap<u64, oneshot::Sender<()>>,
) {
    subscriptions.retain(|_, (task, _)| !task.is_finished());
    cancels.retain(|subscription, _| subscriptions.contains_key(subscription));
}

pub(crate) async fn handle(stream: UnixStream, system: Arc<dyn System>, services: Arc<Services>) {
    let (mut reader, writer) = stream.into_split();
    let (outbox, inbox) = mpsc::channel::<ServerMessage>(256);
    let writer_task = tokio::spawn(write_loop(writer, inbox));
    // Each subscription remembers the token that opened it: only that
    // caller may end it, even on the same connection.
    let mut subscriptions = Subscriptions::new();
    // Model streams end themselves on cancel, with a `stop: cancelled` chunk.
    let mut cancels: HashMap<u64, oneshot::Sender<()>> = HashMap::new();
    let mut next_subscription: u64 = 1;
    let mut greeted = false;
    // The apps that have called on this connection: each counts as
    // connected for client tool calls until it closes, however it ends.
    let mut apps = AppsHere {
        apps: HashSet::new(),
        services: Arc::clone(&services),
    };

    loop {
        let body = tokio::select! {
            body = read_frame(&mut reader) => match body {
                Ok(Some(body)) => body,
                Ok(None) | Err(_) => break,
            },
            // The writer stopped (the peer went away, or a message could
            // not be sent): nothing more can be answered, so stop reading.
            _ = outbox.closed() => break,
        };
        // Subscriptions that ended on their own are forgotten here; ending
        // one again answers `unknown_subscription`.
        forget_finished(&mut subscriptions, &mut cancels);
        // The frame boundary is intact, so an unreadable message is answered
        // and the connection goes on.
        let message = match decode_client(&body) {
            FromClient::Message(message) => message,
            FromClient::Rejected { id, error } => {
                let outcome = Outcome::Error(error);
                let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
                continue;
            }
            FromClient::Garbage(error) => {
                let outcome = Outcome::Error(error);
                let _ = outbox
                    .send(ServerMessage::Response { id: 0, outcome })
                    .await;
                continue;
            }
        };
        let (id, token, call) = match message {
            ClientMessage::Hello { versions, .. } => {
                let Some(version) = negotiate(&versions, ENGINE_VERSIONS) else {
                    let text = format!("this engine speaks versions {ENGINE_VERSIONS:?}");
                    let _ = outbox
                        .send(error(0, ErrorCode::UnsupportedVersion, text))
                        .await;
                    break;
                };
                greeted = true;
                let welcome = ServerMessage::Welcome {
                    version,
                    engine: env!("CARGO_PKG_VERSION").to_string(),
                    // The session event schema the agents host writes.
                    schema: Some(isonomic_proto::agents::SchemaVersion::CURRENT),
                };
                let _ = outbox.send(welcome).await;
                continue;
            }
            ClientMessage::Request { id, token, call } => (id, token, call),
        };
        if !greeted {
            let _ = outbox
                .send(error(id, ErrorCode::HelloRequired, "send hello first"))
                .await;
            continue;
        }

        // Who is calling: no token is the shell; a token is the app it was
        // issued to, with its approved manifest. Then the capability check,
        // before any work. Neither answer ever repeats the token.
        let manifest = match &token {
            None => None,
            Some(token) => match services.apps.manifest(token) {
                Ok(manifest) => Some(manifest),
                Err(error) => {
                    let outcome = Outcome::Error(error);
                    let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
                    continue;
                }
            },
        };
        if let Some(manifest) = &manifest {
            if apps.apps.insert(manifest.id.clone()) {
                services.agents.connected(&manifest.id).await;
            }
        }
        let caller = match &manifest {
            None => Caller::Shell,
            Some(manifest) => Caller::App {
                id: &manifest.id,
                capabilities: &manifest.capabilities,
            },
        };
        if let Err(error) = authorize(caller, &call) {
            let outcome = Outcome::Error(error);
            let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
            continue;
        }
        // Then the person's grants, for an app's data calls (R7 step 4).
        if let Some(manifest) = &manifest {
            if let Err(error) = services.identity.check(manifest, &call).await {
                let outcome = Outcome::Error(error);
                let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
                continue;
            }
        }

        let mut then_shut_down = false;
        let mut then_forward: Option<(u64, StatusFeed)> = None;
        // A subscription that starts forwarding once its reply is out.
        let mut then_listen: Option<(u64, Starter)> = None;
        let mut then_stream: Option<(u64, StreamStarter)> = None;
        let outcome = match call {
            Call::SystemStatus => Outcome::Result(Reply::Status(system.status())),
            Call::SystemSubscribe => {
                // Listen first, snapshot second: no change can fall between.
                let subscription = next_subscription;
                next_subscription += 1;
                let feed = StatusFeed::listen(Arc::clone(&system), services.connections.changes());
                then_forward = Some((subscription, feed));
                Outcome::Result(Reply::Subscribed {
                    subscription,
                    snapshot: system.status(),
                })
            }
            Call::SystemUnsubscribe { subscription }
            | Call::EventsUnsubscribe { subscription }
            | Call::SqlUnsubscribe { subscription }
            | Call::SessionsUnsubscribe { subscription } => {
                match subscriptions.get(&subscription) {
                    Some((_, owner)) if *owner == token => {
                        if let Some((task, _)) = subscriptions.remove(&subscription) {
                            task.abort();
                        }
                        Outcome::Result(Reply::Unsubscribed {})
                    }
                    _ => Outcome::Error(WireError::new(
                        ErrorCode::UnknownSubscription,
                        format!("no subscription {subscription}"),
                    )),
                }
            }
            Call::SystemLogs { service, limit } => {
                let limit = limit.map(|n| n as usize).unwrap_or(DEFAULT_LOG_LINES);
                match system.logs(&service, limit) {
                    Some(lines) => Outcome::Result(Reply::Logs { service, lines }),
                    None => Outcome::Error(WireError::new(
                        ErrorCode::UnknownService,
                        format!("no service named {service}"),
                    )),
                }
            }
            Call::SystemProfile => Outcome::Result(Reply::Profile(system.profile())),
            Call::SystemShutdown => {
                then_shut_down = true;
                Outcome::Result(Reply::ShuttingDown {})
            }
            Call::AppsGrant { manifest } => match services.apps.grant(&manifest) {
                Ok(token) => {
                    services.sql.granted(&manifest);
                    // The approval is recorded; the app's ID and grants
                    // follow it before the window hears it was granted.
                    match services.identity.granted(&manifest).await {
                        Ok(()) => Outcome::Result(Reply::Granted {
                            app: manifest.id,
                            token,
                        }),
                        Err(error) => Outcome::Error(error),
                    }
                }
                Err(error) => Outcome::Error(error),
            },
            Call::ModelsCancel { subscription } => match subscriptions.get(&subscription) {
                Some((task, owner))
                    if *owner == token
                        && !task.is_finished()
                        && cancels.contains_key(&subscription) =>
                {
                    if let Some(cancel) = cancels.remove(&subscription) {
                        let _ = cancel.send(());
                    }
                    // The task sends the last chunk and ends on its own.
                    subscriptions.remove(&subscription);
                    Outcome::Result(Reply::Cancelled {})
                }
                _ => Outcome::Error(WireError::new(
                    ErrorCode::UnknownSubscription,
                    format!("no stream {subscription}"),
                )),
            },
            call if call.interface() == Interface::Models => {
                match services.models.answer(manifest.as_deref(), call).await {
                    Ok(ModelsAnswer::Reply(reply)) => Outcome::Result(reply),
                    Ok(ModelsAnswer::Download {
                        model,
                        total_bytes,
                        start,
                    }) => {
                        let subscription = next_subscription;
                        next_subscription += 1;
                        then_listen = Some((subscription, start));
                        Outcome::Result(Reply::Downloading {
                            subscription,
                            model,
                            total_bytes,
                        })
                    }
                    Ok(ModelsAnswer::Stream { model, start }) => {
                        let subscription = next_subscription;
                        next_subscription += 1;
                        then_stream = Some((subscription, start));
                        Outcome::Result(Reply::Stream {
                            subscription,
                            model,
                        })
                    }
                    Err(error) => Outcome::Error(error),
                }
            }
            Call::IdentityGet(_) => match services.identity.get().await {
                Ok(identity) => Outcome::Result(Reply::Identity(identity)),
                Err(error) => Outcome::Error(error),
            },
            // The recovery kit: shell only (`authorize` above). The words
            // travel in these replies and are never logged here.
            Call::IdentityKitExport(params) => {
                match services.identity.kit_export(params.person_asked).await {
                    Ok(kit) => Outcome::Result(Reply::RecoveryKit(kit)),
                    Err(error) => Outcome::Error(error),
                }
            }
            Call::IdentityKitRestore(restore) => {
                match services.identity.kit_restore(restore).await {
                    Ok(restored) => Outcome::Result(Reply::KitRestored(restored)),
                    Err(error) => Outcome::Error(error),
                }
            }
            Call::IdentityKitSaved(_) => match services.identity.kit_saved().await {
                Ok(()) => Outcome::Result(Reply::Done {}),
                Err(error) => Outcome::Error(error),
            },
            Call::IdentityKitStatus(_) => match services.identity.kit_status().await {
                Ok(status) => Outcome::Result(Reply::KitStatus(status)),
                Err(error) => Outcome::Error(error),
            },
            call if call.interface() == Interface::Permissions => {
                let answered = services.identity.permissions(manifest.as_deref(), call);
                answered.await.map_or_else(Outcome::Error, Outcome::Result)
            }
            call if call.interface() == Interface::Connections => {
                match services.connections.call(call).await {
                    Ok(reply) => Outcome::Result(reply),
                    Err(error) => Outcome::Error(error),
                }
            }
            call if call.interface() == Interface::Agents => {
                match services.agents.answer(manifest.as_deref(), call).await {
                    Ok(AgentsAnswer::Reply(reply)) => Outcome::Result(reply),
                    Ok(AgentsAnswer::Stream(start)) => {
                        let subscription = next_subscription;
                        next_subscription += 1;
                        then_listen = Some((subscription, start));
                        Outcome::Result(Reply::SessionStream { subscription })
                    }
                    Err(error) => Outcome::Error(error),
                }
            }
            call if call.interface() == Interface::Sql => {
                match services.sql.answer(manifest.as_deref(), call).await {
                    Ok(Answer::Reply(reply)) => Outcome::Result(reply),
                    Ok(Answer::Live(rows, live)) => {
                        let subscription = next_subscription;
                        next_subscription += 1;
                        let start: Starter = Box::new(move |s, out| live.start(s, out));
                        then_listen = Some((subscription, start));
                        Outcome::Result(Reply::LiveQuery { subscription, rows })
                    }
                    Err(error) => Outcome::Error(error),
                }
            }
            Call::EventsPublish {
                topic,
                data,
                sender,
                app,
            } => {
                let caller = manifest.as_deref().map(|m| m.id.as_str());
                match services.events.publish(caller, app, topic, data, sender) {
                    Ok(()) => Outcome::Result(Reply::Published {}),
                    Err(error) => Outcome::Error(error),
                }
            }
            Call::EventsSubscribe { topics, app } => {
                let caller = manifest.as_deref().map(|m| m.id.as_str());
                match services.events.subscribe(caller, app, topics) {
                    Ok(listener) => {
                        let subscription = next_subscription;
                        next_subscription += 1;
                        let start: Starter = Box::new(move |s, out| listener.start(s, out));
                        then_listen = Some((subscription, start));
                        Outcome::Result(Reply::Listening { subscription })
                    }
                    Err(error) => Outcome::Error(error),
                }
            }
            call if call.interface() == Interface::Blobs => {
                let app = manifest.as_deref().map(|m| m.id.clone());
                let services = Arc::clone(&services);
                let work = move || services.blobs.answer(app.as_deref(), call);
                match tokio::task::spawn_blocking(work).await {
                    Ok(Ok(reply)) => Outcome::Result(reply),
                    Ok(Err(error)) => Outcome::Error(error),
                    Err(_) => Outcome::Error(WireError::new(
                        ErrorCode::Internal,
                        "the blob store stopped answering",
                    )),
                }
            }
            other => Outcome::Error(WireError::new(
                ErrorCode::UnknownMethod,
                format!("this engine does not serve {} yet", other.method()),
            )),
        };
        let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
        // The reply is out, so no event can arrive before it.
        if let Some((subscription, feed)) = then_forward {
            let task = feed.start(subscription, outbox.clone());
            subscriptions.insert(subscription, (task, token.clone()));
        }
        if let Some((subscription, start)) = then_listen {
            let task = start(subscription, outbox.clone());
            subscriptions.insert(subscription, (task, token.clone()));
        }
        if let Some((subscription, start)) = then_stream {
            let (cancel, cancelled) = oneshot::channel();
            let task = start(subscription, outbox.clone(), cancelled);
            cancels.insert(subscription, cancel);
            subscriptions.insert(subscription, (task, token.clone()));
        }
        if then_shut_down {
            system.request_shutdown();
        }
    }

    for (task, _) in subscriptions.into_values() {
        task.abort();
    }
    drop(outbox);
    let _ = writer_task.await;
    apps.release().await;
}

/// The apps seen on one connection. Released when the connection ends; if
/// it ends by a panic, the release runs on its own task instead.
struct AppsHere {
    apps: HashSet<String>,
    services: Arc<Services>,
}

impl AppsHere {
    async fn release(mut self) {
        for app in std::mem::take(&mut self.apps) {
            self.services.agents.disconnected(&app).await;
        }
    }
}

impl Drop for AppsHere {
    fn drop(&mut self) {
        let apps = std::mem::take(&mut self.apps);
        if apps.is_empty() {
            return;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn finished_subscriptions_are_forgotten_and_open_ones_kept() {
        let mut ended = tokio::spawn(async {});
        (&mut ended).await.unwrap();
        let open = tokio::spawn(std::future::pending::<()>());
        let mut subscriptions = Subscriptions::new();
        subscriptions.insert(1, (ended, None));
        subscriptions.insert(2, (open, None));
        let mut cancels = HashMap::new();
        let (first, _first_rx) = oneshot::channel();
        let (second, _second_rx) = oneshot::channel();
        cancels.insert(1, first);
        cancels.insert(2, second);

        forget_finished(&mut subscriptions, &mut cancels);

        assert_eq!(subscriptions.keys().collect::<Vec<_>>(), [&2]);
        assert_eq!(cancels.keys().collect::<Vec<_>>(), [&2]);
        subscriptions[&2].0.abort();
    }
}
