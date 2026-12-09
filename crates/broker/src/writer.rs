// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection's writer task: the only owner of the socket's write half,
//! so frames never interleave. Messages arrive already framed from the
//! [`Outbox`](crate::outbox::Outbox). A connection never goes quiet on an
//! open socket.

use isonomic_proto::{ErrorCode, Outcome, ServerMessage, WireError};
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::outbox::{OutboxReceiver, Queued};

pub(crate) fn error(id: u64, code: ErrorCode, message: impl Into<String>) -> ServerMessage {
    ServerMessage::Response {
        id,
        outcome: Outcome::Error(WireError::new(code, message)),
    }
}

/// Write every queued frame until the outbox closes, the peer goes away
/// or an event could not be framed. Returning drops the write half, which
/// closes the connection for the peer; the read loop watches for it. Each
/// frame's share of the byte budget is released once it is written.
pub(crate) async fn write_loop<W>(mut writer: W, mut outbox: OutboxReceiver)
where
    W: AsyncWrite + Unpin,
{
    while let Some(queued) = outbox.next().await {
        let Queued::Frame(frame, permit) = queued else {
            return;
        };
        if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
            return;
        }
        drop(permit);
    }
}
