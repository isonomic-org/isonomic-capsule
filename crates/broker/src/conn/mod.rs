// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One client connection: version negotiation, then requests in, responses
//! and events out. A single writer task owns the socket's write half, so
//! frames never interleave. Every connection keeps to the socket's
//! [`Limits`](crate::limits::Limits).

mod apps_here;
mod calls;
mod subscriptions;

use std::collections::HashMap;
use std::sync::Arc;

use isonomic_proto::auth::{authorize, Caller, Interface};
use isonomic_proto::lenient::{decode_client, FromClient};
use isonomic_proto::{
    negotiate, Call, ClientMessage, ErrorCode, Outcome, Reply, ServerMessage, WireError,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::oneshot;

use crate::agents::{AgentsAnswer, Starter};
use crate::limits::{Shared, Slot};
use crate::models::{ModelsAnswer, StreamStarter};
use crate::outbox::Outbox;
use crate::read::read_frame;
use crate::sql::Answer;
use crate::status_feed::StatusFeed;
use crate::system_calls::Answered;
use crate::writer::{error, write_loop};
use crate::{Origin, Services, System, ENGINE_VERSIONS};

use apps_here::AppsHere;
use subscriptions::{forget_finished, over_limit, Kind, Open, Subscriptions};

/// Serve one connection. `slot` is its place in the socket's connection
/// limit, given back when the connection ends. `origin` says where the
/// stream came from: only the window socket can carry the shell.
pub(crate) async fn handle<S>(
    stream: S,
    origin: Origin,
    system: Arc<dyn System>,
    services: Arc<Services>,
    shared: Arc<Shared>,
    slot: Slot,
) where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut reader, writer) = tokio::io::split(stream);
    let (outbox, inbox) = Outbox::new(shared.limits.outbox_bytes);
    let writer_task = tokio::spawn(write_loop(writer, inbox));
    let mut subscriptions = Subscriptions::new();
    // Model streams end themselves on cancel, with a `stop: cancelled` chunk.
    let mut cancels: HashMap<u64, oneshot::Sender<()>> = HashMap::new();
    // Sign-ins waiting for the person; the connection's end drops them.
    let mut waiting = tokio::task::JoinSet::new();
    let mut next_subscription: u64 = 1;
    let mut greeted = false;
    let mut apps = AppsHere::new(Arc::clone(&shared));
    let within = shared.limits.frame_read_timeout;
    // On a place kept for the shell, the first request must be the shell's.
    let mut shell_only = slot.shell_only;

    loop {
        let body = tokio::select! {
            body = read_frame(&mut reader, within) => match body {
                Ok(Some(body)) => body,
                Ok(None) | Err(_) => break,
            },
            // The writer stopped (the peer went away, or a message could
            // not be sent): nothing more can be answered, so stop reading.
            _ = outbox.closed() => break,
        };
        // Subscriptions that ended on their own are forgotten here; ending
        // one again answers `unknown_subscription`.
        forget_finished(&mut subscriptions, &mut cancels, &outbox);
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
        if shell_only {
            if token.is_some() {
                let _ = outbox
                    .send(error(id, ErrorCode::TooLarge, shared.full()))
                    .await;
                break;
            }
            shell_only = false;
        }
        if !greeted {
            let _ = outbox
                .send(error(id, ErrorCode::HelloRequired, "send hello first"))
                .await;
            continue;
        }
        // Without a token, only the window is the shell. Another device is
        // never the shell, and never an app: its token is not even looked
        // up, and no call is open to it yet.
        if let Some(refusal) = origin.refusal(token.is_some(), &call) {
            let outcome = Outcome::Error(refusal);
            let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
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
            if let Err(error) = apps.arrive(&manifest.id) {
                let outcome = Outcome::Error(error);
                let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
                continue;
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

        // Then the connection's own limits, before any work is started.
        if let Some(error) = over_limit(&call, &token, &subscriptions, &shared.limits) {
            let outcome = Outcome::Error(error);
            let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
            continue;
        }

        let mut then_shut_down = false;
        let mut then_forward: Option<(u64, StatusFeed)> = None;
        // A subscription that starts forwarding once its reply is out, and
        // what it follows.
        let mut then_listen: Option<(u64, Starter, Kind)> = None;
        let mut then_stream: Option<(u64, StreamStarter)> = None;
        let call = match crate::system_calls::answer(&*system, call) {
            Answered::Done(outcome) => {
                let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
                continue;
            }
            Answered::Other(call) => call,
        };
        let outcome = match call {
            Call::SystemSubscribe => {
                // Listen first, snapshot second: no change can fall between.
                let subscription = next_subscription;
                next_subscription += 1;
                let feed = StatusFeed::listen(Arc::clone(&system), &services);
                then_forward = Some((subscription, feed));
                Outcome::Result(Reply::Subscribed {
                    subscription,
                    snapshot: system.status(),
                })
            }
            Call::SystemUnsubscribe { .. }
            | Call::EventsUnsubscribe { .. }
            | Call::SqlUnsubscribe { .. }
            | Call::SessionsUnsubscribe { .. } => {
                let (kind, subscription) = Kind::ended_by(&call).expect("an unsubscribe");
                // Each method ends only its own kind: a model stream ends
                // with its `stop` chunk, never by another interface's call.
                match subscriptions.get(&subscription) {
                    Some(open) if open.owner == token && open.kind == kind => {
                        if let Some(open) = subscriptions.remove(&subscription) {
                            open.task.abort();
                        }
                        Outcome::Result(Reply::Unsubscribed {})
                    }
                    _ => Outcome::Error(WireError::new(
                        ErrorCode::UnknownSubscription,
                        format!("no subscription {subscription}"),
                    )),
                }
            }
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
                Some(open)
                    if open.owner == token
                        && !open.task.is_finished()
                        && cancels.contains_key(&subscription) =>
                {
                    if let Some(cancel) = cancels.remove(&subscription) {
                        let _ = cancel.send(());
                    }
                    // The task sends the last chunk and ends on its own. A
                    // stream the outbox already ended stays listed until its
                    // task stops, so that no chunk follows its last one.
                    if !outbox.has_ended(subscription) {
                        subscriptions.remove(&subscription);
                    }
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
                        then_listen = Some((subscription, start, Kind::Download));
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
            call if call.interface() == Interface::Identity => {
                calls::identity(&services, call).await
            }
            call if call.interface() == Interface::Permissions => {
                let answered = services.identity.permissions(manifest.as_deref(), call);
                answered.await.map_or_else(Outcome::Error, Outcome::Result)
            }
            call if call.interface() == Interface::Makers => calls::makers(&services, call).await,
            call if call.interface() == Interface::Connections => {
                match services.connections.call(call).await {
                    Ok(reply) => Outcome::Result(reply),
                    Err(error) => Outcome::Error(error),
                }
            }
            // It waits for the person, or for a save or a fetch, so the
            // connection goes on meanwhile. Dropped with the connection, it
            // ends only the waiting: a pairing goes on for a window that
            // reconnects.
            call @ (Call::AccountSignInFinish(_)
            | Call::AccountWalletPairStatus(_)
            | Call::BackupNow(_)
            | Call::BackupRestore(_)
            | Call::WalletResult(_)
            | Call::WalletApprove(_)) => {
                while waiting.try_join_next().is_some() {}
                let (services, outbox) = (Arc::clone(&services), outbox.clone());
                let app = manifest.as_deref().map(|m| m.id.clone());
                waiting.spawn(async move {
                    let answered = match call.interface() {
                        Interface::Backup => services.backup.call(call).await,
                        Interface::Wallet => services.wallet.call(app, call).await,
                        _ => services.account.call(call).await,
                    };
                    let outcome = answered.map_or_else(Outcome::Error, Outcome::Result);
                    let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
                });
                continue;
            }
            call if call.interface() == Interface::Account => {
                let answered = services.account.call(call).await;
                answered.map_or_else(Outcome::Error, Outcome::Result)
            }
            call if call.interface() == Interface::Backup => {
                let answered = services.backup.call(call).await;
                answered.map_or_else(Outcome::Error, Outcome::Result)
            }
            call if call.interface() == Interface::Wallet => {
                let app = manifest.as_deref().map(|m| m.id.clone());
                let answered = services.wallet.call(app, call).await;
                answered.map_or_else(Outcome::Error, Outcome::Result)
            }
            call if call.interface() == Interface::Agents => {
                match services.agents.answer(manifest.as_deref(), call).await {
                    Ok(AgentsAnswer::Reply(reply)) => Outcome::Result(reply),
                    Ok(AgentsAnswer::Stream(start)) => {
                        let subscription = next_subscription;
                        next_subscription += 1;
                        then_listen = Some((subscription, start, Kind::Session));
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
                        then_listen = Some((subscription, start, Kind::Live));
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
                        then_listen = Some((subscription, start, Kind::Events));
                        Outcome::Result(Reply::Listening { subscription })
                    }
                    Err(error) => Outcome::Error(error),
                }
            }
            call if call.interface() == Interface::Blobs => {
                let app = manifest.as_deref().map(|m| m.id.clone());
                calls::blobs(&services, &shared, app, call).await
            }
            other => Outcome::Error(WireError::new(
                ErrorCode::UnknownMethod,
                format!("this engine does not serve {} yet", other.method()),
            )),
        };
        let _ = outbox.send(ServerMessage::Response { id, outcome }).await;
        // The reply is out, so no event can arrive before it.
        let owner = token.clone();
        let open = |task, kind| Open { task, owner, kind };
        if let Some((subscription, feed)) = then_forward {
            let task = feed.start(subscription, outbox.clone());
            subscriptions.insert(subscription, open(task, Kind::System));
        } else if let Some((subscription, start, kind)) = then_listen {
            let task = start(subscription, outbox.clone());
            subscriptions.insert(subscription, open(task, kind));
        } else if let Some((subscription, start)) = then_stream {
            let (cancel, cancelled) = oneshot::channel();
            let task = start(subscription, outbox.clone(), cancelled);
            cancels.insert(subscription, cancel);
            subscriptions.insert(subscription, open(task, Kind::Stream));
        }
        if then_shut_down {
            system.request_shutdown();
        }
    }

    for open in subscriptions.into_values() {
        open.task.abort();
    }
    waiting.shutdown().await;
    drop(outbox);
    let _ = writer_task.await;
    apps.release();
    drop(slot);
}
