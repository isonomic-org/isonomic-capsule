// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session subscription on the wire.

use broker::agents::Starter;
use harness_core::SessionId;
use harness_host::{Subscription, Update};
use isonomic_proto::agents::{EndReason, SessionEnded};
use isonomic_proto::{Event, ServerMessage};
use tokio::sync::mpsc;

/// Forward a session's events, and its live deltas between them, as
/// `session_event` and `live_delta` events on one subscription, then
/// `session_ended` when the host ends it.
pub(crate) fn stream(mut sub: Subscription, session: SessionId) -> Starter {
    Box::new(
        move |subscription: u64, outbox: mpsc::Sender<ServerMessage>| {
            tokio::spawn(async move {
                // `None` once the session is purged and every event is out.
                while let Some(update) = sub.next_update().await {
                    let event = match update {
                        Update::Event(event) => Event::SessionEvent(Box::new(event)),
                        Update::Delta(delta) => Event::LiveDelta(delta),
                    };
                    let message = ServerMessage::Event {
                        subscription,
                        event,
                    };
                    if outbox.send(message).await.is_err() {
                        return;
                    }
                }
                // The host ends a subscription only when its session is
                // purged, so the app can tell it from a dropped connection.
                let event = Event::SessionEnded(SessionEnded {
                    session,
                    reason: EndReason::Purged,
                });
                let message = ServerMessage::Event {
                    subscription,
                    event,
                };
                let _ = outbox.send(message).await;
            })
        },
    )
}
