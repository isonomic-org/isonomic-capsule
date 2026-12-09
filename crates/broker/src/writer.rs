// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection's writer task: the only owner of the socket's write half,
//! so frames never interleave, and the place a message that cannot be
//! framed is dealt with. A connection never goes quiet on an open socket.

use isonomic_proto::frame::{self, FrameError};
use isonomic_proto::{ErrorCode, Outcome, ServerMessage, WireError};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

pub(crate) fn error(id: u64, code: ErrorCode, message: impl Into<String>) -> ServerMessage {
    ServerMessage::Response {
        id,
        outcome: Outcome::Error(WireError::new(code, message)),
    }
}

/// The frame for `message`. A reply that cannot be framed becomes an error
/// for the same request, so its caller is always answered. An event that
/// cannot be framed has no request to answer: `None`, and the connection
/// closes, which its subscriber sees, rather than a silent gap in a
/// subscription.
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

/// Write every queued message until the outbox closes, the peer goes away
/// or a message cannot be sent. Returning drops the write half, which
/// closes the connection for the peer; the read loop watches for it.
pub(crate) async fn write_loop<W>(mut writer: W, mut outbox: mpsc::Receiver<ServerMessage>)
where
    W: AsyncWrite + Unpin,
{
    while let Some(message) = outbox.recv().await {
        let Some(frame) = frame_for(&message) else {
            return;
        };
        if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
            return;
        }
    }
}
