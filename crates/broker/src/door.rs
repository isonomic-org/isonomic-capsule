// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where a connection came from, and the door for streams that did not
//! arrive on one of the engine's sockets.
//!
//! The shell is the window, known by where it connected: a request with no
//! token is the shell's on the window socket only. The engine socket is for
//! apps that open a connection of their own, so a request on it with no
//! token is refused, whatever it calls. A stream the device network accepted
//! from another of the person's devices is never the shell and never an
//! app: a request on it that carries an app's token is refused without the
//! token being looked up, and so is every call, until the remote caller and
//! its allow-list of calls exist on the wire. The door serves the wire's
//! framing, versions and limits over any byte stream, so the transport only
//! has to hand it the stream.

use std::sync::Arc;

use devices::Fingerprint;
use isonomic_proto::{Call, ErrorCode, WireError};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::task::JoinHandle;

use crate::limits::{Limits, Shared};
use crate::{conn, writer, Services, System};

/// Where a connection came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The window socket: the shell, or an app inside the window by its
    /// token.
    Window,
    /// The engine socket: an app by its token, never the shell.
    EngineSocket,
    /// Another of the person's devices, by its device key fingerprint, as
    /// the device network authenticated it.
    Device(Fingerprint),
}

impl Origin {
    /// Why this origin may not make `call`, if it may not.
    pub(crate) fn refusal(&self, with_token: bool, call: &Call) -> Option<WireError> {
        match self {
            Origin::Window => None,
            Origin::EngineSocket if with_token => None,
            Origin::EngineSocket => Some(WireError::new(
                ErrorCode::CapabilityDenied,
                "a call on an app's connection must carry the app's token",
            )),
            Origin::Device(_) if with_token => Some(WireError::new(
                ErrorCode::CapabilityDenied,
                "a request from another device cannot carry an app's token",
            )),
            Origin::Device(_) => Some(WireError::new(
                ErrorCode::CapabilityDenied,
                format!(
                    "{} is not open to another device on this engine",
                    call.method()
                ),
            )),
        }
    }
}

/// The door for streams from the person's other devices. It has its own
/// connection limit, apart from the engine's sockets', and keeps no places
/// for the shell, which never arrives this way.
pub struct DeviceDoor {
    system: Arc<dyn System>,
    services: Arc<Services>,
    shared: Arc<Shared>,
}

impl DeviceDoor {
    /// The most streams from other devices served at once by default.
    pub const STREAMS: usize = 16;

    /// A door under `limits`, whose shell reserve is ignored. Use
    /// [`DeviceDoor::default_limits`] for the default.
    pub fn new(system: Arc<dyn System>, services: Arc<Services>, limits: Limits) -> Self {
        let limits = Limits {
            shell_reserve: 0,
            ..limits
        };
        Self {
            system,
            services,
            shared: Shared::new(limits),
        }
    }

    /// The engine's limits, with [`DeviceDoor::STREAMS`] connections.
    pub fn default_limits() -> Limits {
        Limits {
            connections: Self::STREAMS,
            ..Limits::default()
        }
    }

    /// Serve `stream` from `device` until it ends. Past the door's limit
    /// the stream is sent one `too_large` error and closed. Must be called
    /// inside a Tokio runtime.
    pub fn serve<S>(&self, stream: S, device: Fingerprint) -> JoinHandle<()>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let Some(slot) = self.shared.admit() else {
            let text = self.shared.full();
            return tokio::spawn(refuse(stream, text));
        };
        tokio::spawn(conn::handle(
            stream,
            Origin::Device(device),
            Arc::clone(&self.system),
            Arc::clone(&self.services),
            Arc::clone(&self.shared),
            slot,
        ))
    }
}

/// Tell a stream past the limit why it is closed, then drop it.
async fn refuse<S>(mut stream: S, text: String)
where
    S: AsyncWrite + Unpin,
{
    let message = writer::error(0, ErrorCode::TooLarge, text);
    if let Ok(frame) = isonomic_proto::frame::encode(&message) {
        let _ = stream.write_all(&frame).await;
        let _ = stream.shutdown().await;
    }
}
