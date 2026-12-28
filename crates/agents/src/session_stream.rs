// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session subscription on the wire.

use broker::agents::Starter;
use harness_core::SessionId;
use harness_host::{Subscription, Update};
use isonomic_proto::agents::{EndReason, SessionEnded};
use isonomic_proto::{Event, ServerMessage};

/// Forward a session's events, and its live deltas between them, as
/// `session_event` and `live_delta` events on one subscription, then
/// `session_ended` when the host ends it.
pub(crate) fn stream(mut sub: Subscription, session: SessionId) -> Starter {
    Box::new(move |subscription: u64, outbox: broker::Outbox| {
        tokio::spawn(async move {
            // `None` once the session is purged and every event is out.
            while let Some(update) = sub.next_update().await {
                let Some(event) = wire_event(update) else {
                    continue;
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
    })
}

/// A host update as the wire event that carries it: durable events and
/// live deltas. The host's live context fill, capture progress and command
/// output have no wire event yet (the SDK's open point), and are never
/// stored, so they are dropped.
fn wire_event(update: Update) -> Option<Event> {
    match update {
        Update::Event(event) => Some(Event::SessionEvent(Box::new(event))),
        Update::Delta(delta) => Some(Event::LiveDelta(delta)),
        Update::Context(_) | Update::Capture(_) | Update::Output(_) => None,
    }
}
