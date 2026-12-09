// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The most one model reply may hold, local or remote. A model that runs
//! on, or a provider that sends far more than any answer needs, ends its
//! reply with a plain error instead of growing a buffer without end.
//!
//! What is counted: the reply's text, reasoning, tool names and tool
//! arguments together; how many tool calls it makes; each call's argument
//! text and name; and, for a remote reply, each event-stream line and
//! event. Past any of them the reply ends with [`Over`]'s words, and
//! nothing more of it is read.
//!
//! The error is not transient: the same request would most likely bring
//! the same reply again, and on a remote provider each try is paid for.
//! A turn ended this way fails rather than being tried again.

use std::collections::HashMap;

use futures_util::StreamExt;
use isonomic_inference_core::ChatChunk;
use isonomic_model_protocol::{Limits, ProtocolError};
use isonomic_provider::{ChatStream, GatewayError};

/// Text, reasoning, tool names and arguments of one reply, together.
pub const REPLY_BYTES: usize = 8 << 20;
/// Tool calls in one reply.
pub const TOOL_CALLS: usize = 128;
/// One tool call's argument text.
pub const ARGUMENT_BYTES: usize = 2 << 20;
/// One tool call's name.
pub const TOOL_NAME_BYTES: usize = 256;
/// One line of a remote reply's event stream.
pub const LINE_BYTES: usize = 1 << 20;
/// One event of a remote reply's event stream, its lines together.
pub const EVENT_BYTES: usize = 4 << 20;

/// The start of every message [`Over`] gives.
const OVER: &str = "The model's reply was larger than this computer accepts";

/// A reply went past one of the bounds; `what` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{OVER}: {what}.")]
pub struct Over {
    pub what: &'static str,
}

impl Over {
    const TEXT: Self = Self {
        what: "too much text",
    };
    pub const CALLS: Self = Self {
        what: "too many tool calls",
    };
    pub const ARGUMENTS: Self = Self {
        what: "a tool call's arguments are too long",
    };
    pub const NAME: Self = Self {
        what: "a tool's name is too long",
    };
    const LINE: Self = Self {
        what: "an event line is too long",
    };
    const EVENT: Self = Self {
        what: "an event is too long",
    };

    /// As the error a chat stream ends with.
    pub fn error(self) -> GatewayError {
        GatewayError::Protocol(self.to_string())
    }
}

/// Whether a chat stream's error is a reply that went past a bound.
pub fn is_over(error: &GatewayError) -> bool {
    matches!(error, GatewayError::Protocol(message) if message.starts_with(OVER))
}

/// The event-stream decoder's limits for a remote reply.
pub(crate) fn decoder_limits() -> Limits {
    Limits {
        max_line_bytes: LINE_BYTES,
        max_event_bytes: EVENT_BYTES,
        max_stream_tool_calls: TOOL_CALLS,
        ..Limits::default()
    }
}

/// The bound a decoder's limit error stands for, if it is one of them.
pub(crate) fn from_decoder(error: &ProtocolError) -> Option<Over> {
    let ProtocolError::Limit { limit, .. } = error else {
        return None;
    };
    match *limit {
        LINE_BYTES => Some(Over::LINE),
        EVENT_BYTES => Some(Over::EVENT),
        TOOL_CALLS => Some(Over::CALLS),
        _ => None,
    }
}

/// What one reply has brought so far.
#[derive(Debug, Default)]
pub struct Tally {
    bytes: usize,
    /// Each call's argument bytes, by index.
    calls: HashMap<u32, usize>,
}

impl Tally {
    /// Count `chunk`, or say which bound it goes past.
    pub fn add(&mut self, chunk: &ChatChunk) -> Result<(), Over> {
        let reasoning = chunk.reasoning.as_ref().map_or(0, String::len);
        self.grow(chunk.delta.len() + reasoning)?;
        for call in &chunk.tool_calls {
            let name = call.name.as_ref().map_or(0, String::len);
            if name > TOOL_NAME_BYTES {
                return Err(Over::NAME);
            }
            if !self.calls.contains_key(&call.index) && self.calls.len() >= TOOL_CALLS {
                return Err(Over::CALLS);
            }
            let arguments = self.calls.entry(call.index).or_default();
            *arguments += call.arguments.len();
            if *arguments > ARGUMENT_BYTES {
                return Err(Over::ARGUMENTS);
            }
            self.grow(name + call.arguments.len())?;
        }
        Ok(())
    }

    fn grow(&mut self, by: usize) -> Result<(), Over> {
        self.bytes += by;
        match self.bytes > REPLY_BYTES {
            true => Err(Over::TEXT),
            false => Ok(()),
        }
    }
}

/// `stream`, ended with [`Over`]'s error at the first chunk that goes
/// past a bound. That chunk is not handed out, and nothing after it is
/// read.
pub fn bounded(stream: ChatStream) -> ChatStream {
    let state = (stream, Tally::default(), false);
    Box::pin(futures_util::stream::unfold(
        state,
        |(mut stream, mut tally, ended)| async move {
            if ended {
                return None;
            }
            let item = stream.next().await?;
            let item = match item {
                Ok(chunk) => match tally.add(&chunk) {
                    Ok(()) => Ok(chunk),
                    Err(over) => return Some((Err(over.error()), (stream, tally, true))),
                },
                Err(error) => Err(error),
            };
            Some((item, (stream, tally, false)))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_inference_core::ToolCallDelta;

    fn call(index: u32, name: Option<&str>, arguments: &str) -> ChatChunk {
        ChatChunk {
            tool_calls: vec![ToolCallDelta {
                index,
                id: None,
                name: name.map(str::to_string),
                arguments: arguments.to_string(),
            }],
            ..ChatChunk::default()
        }
    }

    #[test]
    fn each_bound_is_held_to_the_byte() {
        let mut tally = Tally::default();
        let text = |n: usize| ChatChunk {
            delta: "a".repeat(n),
            ..ChatChunk::default()
        };
        tally.add(&text(REPLY_BYTES)).unwrap();
        assert_eq!(tally.add(&text(1)), Err(Over::TEXT));

        let mut tally = Tally::default();
        let name = "n".repeat(TOOL_NAME_BYTES);
        tally.add(&call(0, Some(&name), "")).unwrap();
        let longer = format!("{name}n");
        assert_eq!(tally.add(&call(1, Some(&longer), "")), Err(Over::NAME));

        let mut tally = Tally::default();
        tally
            .add(&call(0, None, &"x".repeat(ARGUMENT_BYTES)))
            .unwrap();
        assert_eq!(tally.add(&call(0, None, "x")), Err(Over::ARGUMENTS));

        let mut tally = Tally::default();
        for index in 0..TOOL_CALLS as u32 {
            tally.add(&call(index, Some("t"), "{}")).unwrap();
        }
        // More fragments for a call already counted are fine.
        tally.add(&call(0, None, " ")).unwrap();
        let next = TOOL_CALLS as u32;
        assert_eq!(tally.add(&call(next, Some("t"), "")), Err(Over::CALLS));
    }

    #[test]
    fn a_bound_error_is_known_by_its_words() {
        assert!(is_over(&Over::CALLS.error()));
        assert!(!is_over(&GatewayError::Protocol("bad frame".into())));
        assert!(!is_over(&GatewayError::Unavailable(
            Over::CALLS.to_string()
        )));
        let line = ProtocolError::Limit {
            what: "line",
            limit: LINE_BYTES,
        };
        assert_eq!(from_decoder(&line), Some(Over::LINE));
    }
}
