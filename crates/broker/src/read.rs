// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading one client frame. A connection may wait as long as it likes
//! between messages, but once a message has started, all of it must
//! arrive within [`FRAME_READ_TIMEOUT`](crate::limits::FRAME_READ_TIMEOUT).
//! A declared length past `MAX_FRAME_BYTES` is refused before anything is
//! read, and the body's memory grows only as its bytes arrive, so a header
//! alone never reserves a whole frame.

use std::time::Duration;

use isonomic_proto::frame::{self, FrameError};
use tokio::io::{AsyncRead, AsyncReadExt};

/// The first reservation for a body; it grows as bytes arrive.
const FIRST_RESERVE: usize = 8 * 1024;

/// Read one frame's body. `Ok(None)` means the peer closed the connection
/// cleanly between frames. A frame that does not finish within `within` of
/// its first byte fails with `TimedOut`.
pub(crate) async fn read_frame<R>(
    reader: &mut R,
    within: Duration,
) -> Result<Option<Vec<u8>>, FrameError>
where
    R: AsyncRead + Unpin,
{
    let mut prefix = [0u8; 4];
    // Idle between messages: no deadline.
    if reader.read(&mut prefix[..1]).await? == 0 {
        return Ok(None);
    }
    let rest = async {
        reader.read_exact(&mut prefix[1..]).await?;
        let len = frame::body_len(prefix)?;
        let mut body = Vec::with_capacity(len.min(FIRST_RESERVE));
        (&mut *reader)
            .take(len as u64)
            .read_to_end(&mut body)
            .await?;
        if body.len() < len {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        Ok(body)
    };
    match tokio::time::timeout(within, rest).await {
        Ok(body) => body.map(Some),
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!("a message did not finish arriving within {within:?}"),
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_proto::MAX_FRAME_BYTES;
    use tokio::io::AsyncWriteExt;

    const WITHIN: Duration = Duration::from_secs(30);

    #[tokio::test]
    async fn a_whole_frame_is_read_and_a_clean_close_is_none() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client
            .write_all(&[0, 0, 0, 3, b'a', b'b', b'c'])
            .await
            .unwrap();
        drop(client);
        let body = read_frame(&mut server, WITHIN).await.unwrap();
        assert_eq!(body.as_deref(), Some(&b"abc"[..]));
        assert!(read_frame(&mut server, WITHIN).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_declared_length_past_the_limit_is_refused_before_reading_on() {
        let (mut client, mut server) = tokio::io::duplex(64);
        let over = (MAX_FRAME_BYTES as u32 + 1).to_be_bytes();
        client.write_all(&over).await.unwrap();
        let refused = read_frame(&mut server, WITHIN).await.unwrap_err();
        assert!(matches!(refused, FrameError::TooLarge(_)), "{refused}");
        let all = u32::MAX.to_be_bytes();
        client.write_all(&all).await.unwrap();
        let refused = read_frame(&mut server, WITHIN).await.unwrap_err();
        assert!(matches!(refused, FrameError::TooLarge(_)), "{refused}");
    }

    #[tokio::test]
    async fn a_body_cut_short_ends_as_an_unexpected_end() {
        // A body declared at the frame limit, of which a few bytes come.
        let (mut client, mut server) = tokio::io::duplex(1024);
        let declared = (MAX_FRAME_BYTES as u32).to_be_bytes();
        client.write_all(&declared).await.unwrap();
        client.write_all(b"{}").await.unwrap();
        drop(client);
        let ended = read_frame(&mut server, WITHIN).await.unwrap_err();
        let FrameError::Io(error) = ended else {
            panic!("{ended}")
        };
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test(start_paused = true)]
    async fn a_frame_that_stops_arriving_times_out() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[0, 0, 0, 10, b'{']).await.unwrap();
        let started = tokio::time::Instant::now();
        let ended = read_frame(&mut server, WITHIN).await.unwrap_err();
        let FrameError::Io(error) = ended else {
            panic!("{ended}")
        };
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        // On the paused clock: exactly the deadline, from the first byte.
        assert_eq!(started.elapsed(), WITHIN);
        drop(client);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_frame_inside_the_deadline_is_read_and_idle_time_does_not_count() {
        let (mut client, mut server) = tokio::io::duplex(64);
        let reading = tokio::spawn(async move { read_frame(&mut server, WITHIN).await });
        // Idle far longer than the deadline before the first byte.
        tokio::time::sleep(WITHIN * 10).await;
        client.write_all(&[0, 0]).await.unwrap();
        tokio::time::sleep(WITHIN / 2).await;
        client.write_all(&[0, 2, b'{']).await.unwrap();
        tokio::time::sleep(WITHIN / 3).await;
        client.write_all(b"}").await.unwrap();
        let body = reading.await.unwrap().unwrap();
        assert_eq!(body.as_deref(), Some(&b"{}"[..]));
    }
}
