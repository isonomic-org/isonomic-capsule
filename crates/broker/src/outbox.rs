// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection's outbox: every reply and event on their way to the
//! socket, framed as they are queued and held to a byte budget. A peer that
//! reads slowly makes senders wait once its queued frames reach
//! [`OUTBOX_BYTES`](crate::limits::OUTBOX_BYTES), so a connection never
//! holds more than that many bytes of unsent messages, however many
//! subscriptions feed it.
//!
//! The budget has two parts. Replies (and the welcome) have a quarter of
//! it to themselves; events from every subscription on the connection
//! share the rest, and wait their turn for it in the order they came. So
//! however busy an app's subscriptions keep the event part, the read loop
//! is never held up queueing a reply, the shell's or anyone's: a reply
//! waits only for the frames already ahead of it to be written.
//!
//! No single message stops a connection: what does not fit in one frame
//! is never written, and the frames after it still go.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use isonomic_proto::frame;
use isonomic_proto::ServerMessage;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

use limit::Framed;

mod limit;

/// What each queued frame costs beyond its bytes, so that even tiny
/// frames keep the queue's memory within the budget.
const PER_FRAME: usize = 64;

/// Nothing more can be sent: the connection has closed, or the outbox
/// ended this subscription itself (a model stream whose chunk did not fit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the connection has closed")]
pub struct Closed;

/// One frame, holding its share of the byte budget until it is written.
pub(crate) struct Queued(pub(crate) Vec<u8>, pub(crate) OwnedSemaphorePermit);

/// The sending side, shared by a connection's read loop and every
/// subscription it runs.
#[derive(Clone)]
pub struct Outbox {
    queue: mpsc::UnboundedSender<Queued>,
    replies: Budget,
    events: Budget,
    /// Model streams ended here with an error chunk: later chunks on them
    /// are not sent.
    ended: Arc<Mutex<HashSet<u64>>>,
}

/// One part of the byte budget; a frame larger than it takes all of it.
#[derive(Clone)]
struct Budget {
    permits: Arc<Semaphore>,
    bytes: usize,
}

impl Budget {
    fn new(bytes: usize) -> Self {
        let bytes = bytes.max(1);
        let permits = Arc::new(Semaphore::new(bytes));
        Self { permits, bytes }
    }

    fn used(&self) -> usize {
        self.bytes - self.permits.available_permits()
    }
}

/// The receiving side: the connection's writer task.
pub struct OutboxReceiver {
    queue: mpsc::UnboundedReceiver<Queued>,
}

impl Outbox {
    /// An outbox that holds at most `bytes` bytes of unsent frames: a
    /// quarter for replies, the rest for events.
    pub fn new(bytes: usize) -> (Self, OutboxReceiver) {
        let replies = bytes / 4;
        let events = bytes.saturating_sub(replies);
        let (queue, receiver) = mpsc::unbounded_channel();
        let outbox = Self {
            queue,
            replies: Budget::new(replies),
            events: Budget::new(events),
            ended: Arc::default(),
        };
        (outbox, OutboxReceiver { queue: receiver })
    }

    /// Queue `message`, waiting while the budget is spent. No message
    /// stops the connection: a reply that cannot be framed is sent as an
    /// error for the same request, so its caller is always answered, and an
    /// event that cannot be framed is left out (see [`frame_for`]).
    pub async fn send(&self, message: ServerMessage) -> Result<(), Closed> {
        let budget = match message {
            ServerMessage::Event { .. } => &self.events,
            _ => &self.replies,
        };
        let frame = match self.frame_for(&message) {
            Framed::Frame(frame) => frame,
            Framed::LeftOut => return Ok(()),
            Framed::Ended => return Err(Closed),
        };
        let share = (frame.len() + PER_FRAME).min(budget.bytes);
        let share = u32::try_from(share).unwrap_or(u32::MAX);
        let permits = Arc::clone(&budget.permits);
        let permit = tokio::select! {
            permit = permits.acquire_many_owned(share) => permit.map_err(|_| Closed)?,
            _ = self.queue.closed() => return Err(Closed),
        };
        self.queue.send(Queued(frame, permit)).map_err(|_| Closed)
    }

    fn ended(&self) -> std::sync::MutexGuard<'_, HashSet<u64>> {
        self.ended.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether this outbox has ended `subscription`, a model stream whose
    /// chunk did not fit: its later events are refused.
    pub fn has_ended(&self, subscription: u64) -> bool {
        self.ended().contains(&subscription)
    }

    /// Forget a subscription that has ended on the connection, so the
    /// streams this outbox ended do not pile up for the connection's life.
    /// Call it only once the subscription's task has stopped sending.
    pub fn forget(&self, subscription: u64) {
        self.ended().remove(&subscription);
    }

    /// Resolves once the writer has stopped: the peer went away, or a
    /// message could not be sent.
    pub async fn closed(&self) {
        self.queue.closed().await
    }

    /// The bytes queued and not yet written, each frame counted with its
    /// share of the queue's own memory.
    pub fn queued_bytes(&self) -> usize {
        self.replies.used() + self.events.used()
    }
}

impl OutboxReceiver {
    pub(crate) async fn next(&mut self) -> Option<Queued> {
        self.queue.recv().await
    }

    /// The next message, decoded again; `None` once the outbox has closed.
    pub async fn recv(&mut self) -> Option<ServerMessage> {
        let Queued(frame, _) = self.queue.recv().await?;
        frame::decode(&frame[4..]).ok()
    }

    /// The next message if one is queued already.
    pub fn try_recv(&mut self) -> Option<ServerMessage> {
        let Queued(frame, _) = self.queue.try_recv().ok()?;
        frame::decode(&frame[4..]).ok()
    }
}

#[cfg(test)]
mod tests;
