// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A chat-format provider reports a reply's usage after its finish
//! reason, in a chunk of its own. The chunk with the finish reason is the
//! last one a caller reads (the wire's `models.stream` stops there), so it
//! is held until the reply's stream ends, for at most [`HOLD`] from when it
//! came. The reply's stream is read on meanwhile, so the usage reaches the
//! reply's tap.
//!
//! - **One deadline:** bytes that come during the hold (a keep-alive, say)
//!   never move it.
//! - **The finish wins:** anything that ends the stream during the hold
//!   (the deadline, an error, the remote switch turned off) ends the hold,
//!   and the held finish is handed on: the reply is whole.
//! - Any chunk after the finish reason is left out.

use std::time::Duration;

use futures_util::StreamExt;
use isonomic_inference_core::ChatChunk;
use isonomic_provider::{ChatStream, GatewayError};

/// How long a finish is held for what follows it, in the engine.
pub const HOLD: Duration = Duration::from_secs(2);

enum State {
    Reading(ChatStream),
    Done,
}

/// `stream` with its finish held for at most `hold`; `None` hands every
/// chunk on as it comes.
pub(crate) fn held(stream: ChatStream, hold: Option<Duration>) -> ChatStream {
    let Some(hold) = hold else { return stream };
    Box::pin(futures_util::stream::unfold(
        State::Reading(stream),
        move |state| async move {
            let State::Reading(mut stream) = state else {
                return None;
            };
            let item: Result<ChatChunk, GatewayError> = stream.next().await?;
            match item {
                Ok(chunk) if chunk.finish_reason.is_some() => {
                    let deadline = tokio::time::Instant::now() + hold;
                    // Read to the end, or to the deadline; what is read is
                    // the usage (for the tap) and nothing a caller gets.
                    let rest = async { while stream.next().await.is_some() {} };
                    if tokio::time::timeout_at(deadline, rest).await.is_err() {
                        capsule_core::log::line(
                            "remote models: a reply's usage did not follow its finish in time",
                        );
                    }
                    drop(stream);
                    Some((Ok(chunk), State::Done))
                }
                other => Some((other, State::Reading(stream))),
            }
        },
    ))
}

#[cfg(test)]
#[path = "remote_hold_tests.rs"]
mod tests;
