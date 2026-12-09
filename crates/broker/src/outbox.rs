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

use isonomic_proto::frame::{self, FrameError};
use isonomic_proto::models::{ModelChunk, StopReason};
use isonomic_proto::{ErrorCode, Event, ServerMessage, WireError, MAX_FRAME_BYTES};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

use crate::writer::error;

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

/// What goes out for one message.
enum Framed {
    Frame(Vec<u8>),
    /// An event that cannot be framed, left out.
    LeftOut,
    /// An event on a model stream this outbox has already ended.
    Ended,
}

impl Outbox {
    /// The frame for `message`. A reply that cannot be framed becomes an
    /// error for the same request. An event that cannot be framed has no
    /// request to answer, and is left out without closing the connection:
    /// a durable session event's absence shows its reader a gap at its
    /// seq, a live delta is replaced by the durable event that follows, a
    /// live query's next result replaces the whole of this one, and other
    /// events go stale until the next one that fits. A model chunk is
    /// replaced by a last chunk, `stop: error` with `too_large`, and the
    /// stream sends nothing more. Each event left out is logged once with
    /// its subscription, kind and size, never its content.
    fn frame_for(&self, message: &ServerMessage) -> Framed {
        if let ServerMessage::Event { subscription, .. } = message {
            if self.ended().contains(subscription) {
                return Framed::Ended;
            }
        }
        let failure = match frame::encode(message) {
            Ok(frame) => return Framed::Frame(frame),
            Err(failure) => failure,
        };
        let (subscription, event) = match message {
            ServerMessage::Event {
                subscription,
                event,
            } => (*subscription, event),
            ServerMessage::Response { id, .. } => {
                let code = match failure {
                    FrameError::TooLarge(_) => ErrorCode::TooLarge,
                    _ => ErrorCode::Internal,
                };
                let text = format!("the reply could not be sent: {failure}");
                let reply = frame::encode(&error(*id, code, text));
                return reply.map_or(Framed::LeftOut, Framed::Frame);
            }
            // `welcome` is a few fields and always fits.
            _ => return Framed::LeftOut,
        };
        let why = match failure {
            FrameError::TooLarge(bytes) => {
                format!("is {bytes} bytes, over the {MAX_FRAME_BYTES}-byte frame limit")
            }
            _ => "could not be encoded".to_string(),
        };
        capsule_core::log::line(&format!(
            "broker: a {} event on subscription {subscription} {why}; left out",
            kind(event)
        ));
        let Event::ModelChunk(_) = event else {
            return Framed::LeftOut;
        };
        self.ended().insert(subscription);
        let code = match failure {
            FrameError::TooLarge(_) => ErrorCode::TooLarge,
            _ => ErrorCode::Internal,
        };
        let chunk = ModelChunk {
            stop: Some(StopReason::Error),
            error: Some(WireError::new(code, format!("a chunk {why}"))),
            ..ModelChunk::default()
        };
        let last = ServerMessage::Event {
            subscription,
            event: Event::ModelChunk(chunk),
        };
        frame::encode(&last).map_or(Framed::LeftOut, Framed::Frame)
    }
}

/// An event's wire name, as `event` carries it.
fn kind(event: &Event) -> &'static str {
    match event {
        Event::ServiceStatus(_) => "service_status",
        Event::ModelChunk(_) => "model_chunk",
        Event::DownloadProgress(_) => "download_progress",
        Event::AppEvent(_) => "app_event",
        Event::RowsChanged(_) => "rows_changed",
        Event::SessionEvent(_) => "session_event",
        Event::LiveDelta(_) => "live_delta",
        Event::SessionEnded(_) => "session_ended",
        Event::Connection(_) => "connection",
        _ => "unrecognized",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_proto::{Event, ServiceState, ServiceStatus};
    use std::future::Future;
    use std::task::{Context, Waker};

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
        // The whole event part, and no more.
        assert_eq!(outbox.queued_bytes(), 768);
        assert!(receiver.recv().await.is_some());
    }

    fn reply(id: u64) -> ServerMessage {
        ServerMessage::Response {
            id,
            outcome: isonomic_proto::Outcome::Result(isonomic_proto::Reply::Unsubscribed {}),
        }
    }

    #[tokio::test]
    async fn events_that_fill_their_part_never_hold_up_a_reply() {
        let (outbox, mut receiver) = Outbox::new(4096);
        outbox.send(event(2900)).await.unwrap();
        // Events past their part wait...
        let more = outbox.clone();
        let waiting = tokio::spawn(async move { more.send(event(2900)).await });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        // ...but a reply is queued at once, behind the frame already in.
        outbox.send(reply(7)).await.unwrap();
        assert!(matches!(
            receiver.recv().await,
            Some(ServerMessage::Event { .. })
        ));
        assert_eq!(receiver.recv().await, Some(reply(7)));
        waiting.await.unwrap().unwrap();
        assert!(receiver.recv().await.is_some());
    }

    #[tokio::test]
    async fn many_tiny_frames_are_held_to_the_budget_too() {
        let (outbox, _receiver) = Outbox::new(4096);
        // Send until a send has to wait, without any clock.
        let mut queued = 0;
        let mut context = Context::from_waker(Waker::noop());
        loop {
            let send = std::pin::pin!(outbox.send(event(1)));
            if send.poll(&mut context).is_pending() {
                break;
            }
            queued += 1;
        }
        assert!(queued > 0 && queued * PER_FRAME <= 3072, "{queued}");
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

    #[tokio::test]
    async fn an_event_too_large_to_frame_is_left_out_and_logged_without_its_content() {
        let (outbox, mut receiver) = Outbox::new(4096);
        let mut huge = event(1);
        if let ServerMessage::Event {
            subscription,
            event: Event::ServiceStatus(status),
        } = &mut huge
        {
            *subscription = 41;
            status.name = "secret".repeat(MAX_FRAME_BYTES / 6 + 1);
        }
        outbox.send(huge).await.unwrap();
        outbox.send(event(3)).await.unwrap();
        // Only the event after it is queued, and the outbox stays open.
        assert_eq!(receiver.try_recv(), Some(event(3)));
        assert_eq!(receiver.try_recv(), None);
        outbox.send(reply(2)).await.unwrap();
        assert_eq!(receiver.try_recv(), Some(reply(2)));
        let tail = capsule_core::log::tail();
        let line = tail
            .iter()
            .find(|line| line.contains("subscription 41"))
            .expect("the event left out is logged");
        assert!(line.contains("service_status"), "{line}");
        assert!(line.contains("bytes, over the"), "{line}");
        assert!(!line.contains("secret"), "{line}");
    }

    fn chunk(subscription: u64, text: String) -> ServerMessage {
        ServerMessage::Event {
            subscription,
            event: Event::ModelChunk(ModelChunk::text(text)),
        }
    }

    #[tokio::test]
    async fn a_model_chunk_too_large_ends_its_stream_with_an_error_chunk() {
        let (outbox, mut receiver) = Outbox::new(4096);
        outbox.send(chunk(5, "a".into())).await.unwrap();
        outbox
            .send(chunk(5, "b".repeat(MAX_FRAME_BYTES + 1)))
            .await
            .unwrap();
        assert_eq!(receiver.try_recv(), Some(chunk(5, "a".into())));
        let Some(ServerMessage::Event {
            subscription: 5,
            event: Event::ModelChunk(last),
        }) = receiver.try_recv()
        else {
            panic!("no last chunk")
        };
        assert_eq!(last.stop, Some(StopReason::Error));
        assert_eq!(last.error.unwrap().code, ErrorCode::TooLarge);
        assert!(last.text.is_empty());
        // The stream is over: its later chunks are refused, so its sender
        // stops, while other subscriptions and replies still go.
        assert_eq!(outbox.send(chunk(5, "c".into())).await, Err(Closed));
        outbox.send(chunk(6, "d".into())).await.unwrap();
        outbox.send(reply(9)).await.unwrap();
        assert_eq!(receiver.try_recv(), Some(chunk(6, "d".into())));
        assert_eq!(receiver.try_recv(), Some(reply(9)));
        assert_eq!(receiver.try_recv(), None);
    }

    #[tokio::test]
    async fn an_app_event_too_large_is_dropped_and_the_next_goes() {
        let (outbox, mut receiver) = Outbox::new(4096);
        let app_event = |data: String| ServerMessage::Event {
            subscription: 3,
            event: Event::AppEvent(isonomic_proto::AppEvent {
                topic: "notes.saved".into(),
                data: isonomic_proto::Json(serde_json::json!(data)),
                sender: None,
            }),
        };
        outbox
            .send(app_event("y".repeat(MAX_FRAME_BYTES)))
            .await
            .unwrap();
        outbox.send(app_event("small".into())).await.unwrap();
        assert_eq!(receiver.try_recv(), Some(app_event("small".into())));
        assert_eq!(receiver.try_recv(), None);
    }
}
