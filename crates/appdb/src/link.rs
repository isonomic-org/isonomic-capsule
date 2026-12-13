// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One connection to the server over its Unix socket: opened, driven until
//! the server has closed it, and asked to stop a statement still running.
//!
//! The pools count a connection until it has closed on the server ([`Slot`]
//! in `pool`). The client's own driver is done once it has sent its goodbye;
//! the stream here also waits, as it shuts down, for the server to close its
//! end, so the place is given back only once the server has let go.

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::UnixStream;
use tokio_postgres::{CancelToken, Client, Config, NoTls};

/// The server's socket in `dir` for `port`.
pub(crate) fn socket(dir: &Path, port: u16) -> PathBuf {
    dir.join(format!(".s.PGSQL.{port}"))
}

/// Open a connection on `socket` as `config` says, driven in the
/// background; `held` is dropped once the server has closed it.
pub(crate) async fn open(
    socket: &Path,
    config: &Config,
    held: impl Send + 'static,
) -> Result<(Client, Canceller), String> {
    let stream = UnixStream::connect(socket)
        .await
        .map_err(|e| e.to_string())?;
    let stream = Closing {
        stream,
        shut: false,
    };
    let (client, connection) = config
        .connect_raw(stream, NoTls)
        .await
        .map_err(|e| crate::pg::message(&e))?;
    let canceller = Canceller {
        token: client.cancel_token(),
        socket: socket.to_path_buf(),
    };
    tokio::spawn(async move {
        let _ = connection.await;
        drop(held);
    });
    Ok((client, canceller))
}

/// Asks the server to stop what a connection is running.
pub(crate) struct Canceller {
    token: CancelToken,
    socket: PathBuf,
}

impl Canceller {
    /// Ask, in the background: the connection is being let go and nobody
    /// waits for its answer. Nothing is asked once the engine is stopping.
    pub(crate) fn cancel(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (token, socket) = (self.token.clone(), self.socket.clone());
        runtime.spawn(async move {
            if let Ok(stream) = UnixStream::connect(&socket).await {
                let _ = token.cancel_query_raw(stream, NoTls).await;
            }
        });
    }
}

/// A stream whose shutdown is done once the server has closed its end too.
struct Closing {
    stream: UnixStream,
    shut: bool,
}

impl AsyncRead for Closing {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Closing {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.shut {
            ready!(Pin::new(&mut self.stream).poll_shutdown(cx))?;
            self.shut = true;
        }
        // Whatever the server still sends is of no use now: read to its end.
        let mut scratch = [0u8; 512];
        loop {
            let mut buf = ReadBuf::new(&mut scratch);
            match ready!(Pin::new(&mut self.stream).poll_read(cx, &mut buf)) {
                Ok(()) if buf.filled().is_empty() => return Poll::Ready(Ok(())),
                Ok(()) => continue,
                Err(_) => return Poll::Ready(Ok(())),
            }
        }
    }
}
