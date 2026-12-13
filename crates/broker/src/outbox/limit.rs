// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What goes out for a message too large for one frame: a reply is
//! answered in place, an event is left out, and a model stream is ended.
//! Each is logged once, by kind, id and size, never by content.

use std::fmt::{self, Write as _};

use isonomic_proto::frame::{self, FrameError};
use isonomic_proto::models::{ModelChunk, StopReason};
use isonomic_proto::{ErrorCode, Event, Outcome, Reply, ServerMessage, WireError, MAX_FRAME_BYTES};

use super::Outbox;
use crate::writer::error;

/// What goes out for one message.
pub(super) enum Framed {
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
    /// stream sends nothing more. Each reply answered in place and each
    /// event left out is logged once with its request id or subscription,
    /// its kind and size, never its content.
    pub(super) fn frame_for(&self, message: &ServerMessage) -> Framed {
        if let ServerMessage::Event { subscription, .. } = message {
            if self.ended().contains(subscription) {
                return Framed::Ended;
            }
        }
        let failure = match frame::encode(message) {
            Ok(frame) => return Framed::Frame(frame),
            Err(failure) => failure,
        };
        let why = match failure {
            FrameError::TooLarge(bytes) => {
                format!("is {bytes} bytes, over the {MAX_FRAME_BYTES}-byte frame limit")
            }
            _ => "could not be encoded".to_string(),
        };
        let (code, code_name) = match failure {
            FrameError::TooLarge(_) => (ErrorCode::TooLarge, "too_large"),
            _ => (ErrorCode::Internal, "internal"),
        };
        let (subscription, event) = match message {
            ServerMessage::Event {
                subscription,
                event,
            } => (*subscription, event),
            ServerMessage::Response { id, outcome } => {
                capsule_core::log::line(&format!(
                    "broker: a {} reply to request {id} {why}; answered {code_name} instead",
                    outcome_kind(outcome),
                ));
                let text = format!("the reply could not be sent: {failure}");
                let reply = frame::encode(&error(*id, code, text));
                return reply.map_or(Framed::LeftOut, Framed::Frame);
            }
            // `welcome` is a few fields and always fits.
            _ => return Framed::LeftOut,
        };
        capsule_core::log::line(&format!(
            "broker: a {} event on subscription {subscription} {why}; left out",
            kind(event)
        ));
        let Event::ModelChunk(_) = event else {
            return Framed::LeftOut;
        };
        self.ended().insert(subscription);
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

/// A reply's wire name (`session_list`, say), or `error`.
fn outcome_kind(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Result(reply) => reply_kind(reply),
        Outcome::Error(_) => "error".to_string(),
    }
}

/// A reply's wire name, in snake case, read from the start of its debug
/// form: writing stops at the variant's name, so none of its content is
/// formatted, however large.
pub(super) fn reply_kind(reply: &Reply) -> String {
    struct Name(String);
    impl fmt::Write for Name {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            for c in text.chars() {
                if !c.is_ascii_alphanumeric() {
                    return Err(fmt::Error);
                }
                if c.is_ascii_uppercase() && !self.0.is_empty() {
                    self.0.push('_');
                }
                self.0.push(c.to_ascii_lowercase());
            }
            Ok(())
        }
    }
    let mut name = Name(String::new());
    let _ = write!(name, "{reply:?}");
    if name.0.is_empty() {
        "unrecognized".to_string()
    } else {
        name.0
    }
}
