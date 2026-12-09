// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection's outbox: every reply and event on their way to the
//! socket, framed as they are queued and held to a byte budget. A peer that
//! reads slowly makes senders wait once its queued frames reach
//! [`OUTBOX_BYTES`](crate::limits::OUTBOX_BYTES), so a connection never
//! holds more than that many bytes of unsent messages, however many
//! subscriptions feed it.

use std::sync::Arc;

use isonomic_proto::frame::{self, FrameError};
use isonomic_proto::{ErrorCode, ServerMessage};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

use crate::writer::error;

/// The queue behind the byte budget: frames, not messages.
const QUEUED_FRAMES: usize = 256;

/// The connection is gone: nothing more can be sent on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the connection has closed")]
pub struct Closed;

pub(crate) enum Queued {
    /// One frame, holding its share of the byte budget until it is written.
    Frame(Vec<u8>, OwnedSemaphorePermit),
    /// An event that could not be framed: close the connection rather
    /// than leave a silent gap in a subscription.
    Close,
}

/// The sending side, shared by a connection's read loop and every
/// subscription it runs.
#[derive(Clone)]
pub struct Outbox {
    queue: mpsc::Sender<Queued>,
    budget: Arc<Semaphore>,
    /// The budget in bytes; a frame larger than it takes all of it.
    bytes: usize,
}

/// The receiving side: the connection's writer task.
pub struct OutboxReceiver {
    queue: mpsc::Receiver<Queued>,
}

impl Outbox {
    /// An outbox that holds at most `bytes` bytes of unsent frames.
    pub fn new(bytes: usize) -> (Self, OutboxReceiver) {
        let bytes = bytes.max(1);
        let (queue, receiver) = mpsc::channel(QUEUED_FRAMES);
        let budget = Arc::new(Semaphore::new(bytes));
        let outbox = Self {
            queue,
            budget,
            bytes,
        };
        (outbox, OutboxReceiver { queue: receiver })
    }

    /// Queue `message`, waiting while the budget is spent. A reply that
    /// cannot be framed is sent as an error for the same request, so its
    /// caller is always answered.
    pub async fn send(&self, message: ServerMessage) -> Result<(), Closed> {
        let Some(frame) = frame_for(&message) else {
            return self.queue.send(Queued::Close).await.map_err(|_| Closed);
        };
        let share = frame.len().clamp(1, self.bytes);
        let share = u32::try_from(share).unwrap_or(u32::MAX);
        let budget = Arc::clone(&self.budget);
        let permit = tokio::select! {
            permit = budget.acquire_many_owned(share) => permit.map_err(|_| Closed)?,
            _ = self.queue.closed() => return Err(Closed),
        };
        let queued = Queued::Frame(frame, permit);
        self.queue.send(queued).await.map_err(|_| Closed)
    }

    /// Resolves once the writer has stopped: the peer went away, or a
    /// message could not be sent.
    pub async fn closed(&self) {
        self.queue.closed().await
    }

    /// The bytes queued and not yet written.
    pub fn queued_bytes(&self) -> usize {
        self.bytes - self.budget.available_permits()
    }
}

impl OutboxReceiver {
    pub(crate) async fn next(&mut self) -> Option<Queued> {
        self.queue.recv().await
    }

    /// The next message, decoded again; `None` once the outbox has closed
    /// or an event could not be sent.
    pub async fn recv(&mut self) -> Option<ServerMessage> {
        match self.queue.recv().await? {
            Queued::Frame(frame, _) => frame::decode(&frame[4..]).ok(),
            Queued::Close => None,
        }
    }

    /// The next message if one is queued already.
    pub fn try_recv(&mut self) -> Option<ServerMessage> {
        match self.queue.try_recv().ok()? {
            Queued::Frame(frame, _) => frame::decode(&frame[4..]).ok(),
            Queued::Close => None,
        }
    }
}

/// The frame for `message`. A reply that cannot be framed becomes an error
/// for the same request. An event that cannot be framed has no request to
/// answer: `None`, and the connection closes, which its subscriber sees.
fn frame_for(message: &ServerMessage) -> Option<Vec<u8>> {
    let failure = match frame::encode(message) {
        Ok(frame) => return Some(frame),
        Err(failure) => failure,
    };
    let ServerMessage::Response { id, .. } = message else {
        capsule_core::log::line(&format!(
            "broker: an event could not be sent ({failure}); closing the connection"
        ));
        return None;
    };
    let code = match failure {
        FrameError::TooLarge(_) => ErrorCode::TooLarge,
        _ => ErrorCode::Internal,
    };
    let text = format!("the reply could not be sent: {failure}");
    frame::encode(&error(*id, code, text)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_proto::{Event, ServiceState, ServiceStatus};

    fn event(name_bytes: usize) -> ServerMessage {
        ServerMessage::Event {
            subscription: 1,
            event: Event::ServiceStatus(ServiceStatus {
                name: "x".repeat(name_bytes),
                tier: 1,
                state: ServiceState::Healthy,
                restart_count: 0,
                last_healthy_unix: None,
            }),
        }
    }

    #[tokio::test]
    async fn a_full_budget_holds_the_sender_until_a_frame_is_written() {
        let (outbox, mut receiver) = Outbox::new(4096);
        outbox.send(event(3000)).await.unwrap();
        assert!(outbox.queued_bytes() > 3000);

        // A second frame does not fit beside the first: it waits.
        let second = outbox.clone();
        let waiting = tokio::spawn(async move { second.send(event(3000)).await });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        assert!(outbox.queued_bytes() <= 4096);

        // Writing the first frame frees its bytes, and the second goes in.
        assert!(receiver.recv().await.is_some());
        waiting.await.unwrap().unwrap();
        assert!(receiver.recv().await.is_some());
        assert_eq!(outbox.queued_bytes(), 0);
    }

    #[tokio::test]
    async fn a_frame_larger_than_the_budget_still_goes_alone() {
        let (outbox, mut receiver) = Outbox::new(1024);
        outbox.send(event(5000)).await.unwrap();
        assert_eq!(outbox.queued_bytes(), 1024);
        assert!(receiver.recv().await.is_some());
    }

    #[tokio::test]
    async fn sending_after_the_writer_stopped_fails_and_frees_the_waiters() {
        let (outbox, receiver) = Outbox::new(1024);
        outbox.send(event(900)).await.unwrap();
        let second = outbox.clone();
        let waiting = tokio::spawn(async move { second.send(event(900)).await });
        tokio::task::yield_now().await;
        drop(receiver);
        assert_eq!(waiting.await.unwrap(), Err(Closed));
        assert_eq!(outbox.send(event(1)).await, Err(Closed));
    }
}
