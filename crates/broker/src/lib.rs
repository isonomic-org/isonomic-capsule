// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Broker: the engine's socket server (architecture spec, section 4.6).
//!
//! It serves the `system` interface (status of every service, a
//! subscription to status changes, recent logs, the hardware profile and an
//! ordered shutdown), the `apps` interface, which grants capability
//! tokens, and the app interfaces: `blobs`, `events` and `sql`. Every request is checked against its caller's token first.
//!
//! It serves two sockets, the window's and the engine's, and through
//! [`DeviceDoor`] any byte stream the device network hands it from another
//! of the person's devices. Only the window socket can carry the shell (see
//! [`Origin`]).

pub mod account;
pub mod agents;
pub mod apps;
pub mod backup;
pub mod blobs;
mod conn;
pub mod connections;
mod door;
pub mod events;
pub mod host;
pub mod identity;
pub mod limits;
pub mod models;
pub mod outbox;
mod random;
mod read;
pub mod room;
pub mod sql;
mod status_feed;
pub mod system_calls;
pub mod wallet;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use isonomic_proto::{HardwareProfile, ServiceStatus, SystemStatus};
use tokio::net::UnixListener;
use tokio::sync::broadcast;

pub use account::{Account, NoAccount};
pub use agents::{Agents, AgentsAnswer, NoAgents};
pub use apps::{Apps, TokenKey};
pub use backup::{Backup, NoBackup};
pub use blobs::Blobs;
pub use connections::{Connections, NoConnections};
pub use door::{DeviceDoor, Origin};
pub use events::Events;
pub use host::StackSystem;
pub use identity::{Identity, NoIdentity};
pub use limits::Limits;
pub use models::{Models, ModelsAnswer, NoModels};
pub use outbox::{Closed, Outbox, OutboxReceiver};
pub use room::Room;
pub use sql::Sql;
pub use wallet::{NoWallet, Wallet};

/// Protocol versions this engine speaks.
pub const ENGINE_VERSIONS: &[u32] = &[isonomic_proto::PROTOCOL_VERSION];

/// What the broker needs from the engine. The real implementation wraps the
/// supervisor's stack; tests use a fake.
pub trait System: Send + Sync + 'static {
    fn status(&self) -> SystemStatus;
    /// A receiver that sees every status change from now on.
    fn changes(&self) -> broadcast::Receiver<ServiceStatus>;
    /// Recent log lines of one service; `None` if there is no such service.
    fn logs(&self, service: &str, limit: usize) -> Option<Vec<String>>;
    fn profile(&self) -> HardwareProfile;
    /// `system.retry`: start a degraded service again, in the background;
    /// its outcome arrives as status changes. Refused for a service that
    /// does not exist (`unknown_service`) or is not degraded
    /// (`not_degraded`).
    fn retry(&self, service: &str) -> Result<(), isonomic_proto::WireError> {
        Err(isonomic_proto::WireError::new(
            isonomic_proto::ErrorCode::UnknownMethod,
            format!("this engine cannot retry {service}"),
        ))
    }
    /// Ask the engine to stop everything in order.
    fn request_shutdown(&self);
}

#[derive(Debug, thiserror::Error)]
pub enum BindError {
    #[error("another engine is already serving {0}")]
    AlreadyRunning(PathBuf),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// The bound engine and window sockets together with the lock that makes
/// this engine the only one serving its Capsule. Dropping it releases all
/// three.
pub struct EngineSocket {
    listener: UnixListener,
    window: UnixListener,
    _lock: std::fs::File,
}

/// The window socket beside the engine socket at `engine`.
pub fn window_beside(engine: &Path) -> PathBuf {
    engine.with_file_name(isonomic_proto::locate::WINDOW_SOCKET)
}

/// Bind the engine socket at `socket` and the window socket beside it, both
/// user-only. Single instance is decided by an
/// advisory lock on `engine.lock` beside the socket, not by probing the
/// socket: the kernel drops the lock when its holder dies, so a crashed
/// engine never blocks the next one, and a live one always does. Whatever
/// socket files are left behind once the lock is ours are stale and
/// replaced. The window socket is bound last, so a window that can connect
/// finds the whole engine there.
/// Must be called inside a Tokio runtime.
pub fn bind(socket: &Path) -> Result<EngineSocket, BindError> {
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(socket.with_extension("lock"))?;
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open and owned by `lock` for this call.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(match error.kind() {
                std::io::ErrorKind::WouldBlock => BindError::AlreadyRunning(socket.to_path_buf()),
                _ => BindError::Io(error),
            });
        }
    }
    let listener = listen(socket)?;
    let window = listen(&window_beside(socket))?;
    Ok(EngineSocket {
        listener,
        window,
        _lock: lock,
    })
}

/// Listen on `socket`, user-only, in place of a stale file.
fn listen(socket: &Path) -> std::io::Result<UnixListener> {
    match std::fs::remove_file(socket) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(socket)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// What the broker serves beyond `system`: the approved apps (which check
/// every token) and each app interface.
pub struct Services {
    /// Shared with the agents host, which resolves the same tokens.
    pub apps: Arc<Apps>,
    pub blobs: Blobs,
    pub events: Events,
    pub sql: Sql,
    pub agents: Arc<dyn Agents>,
    pub models: Arc<dyn Models>,
    /// The person's Isonomic ID (`identity.get`, shell only).
    pub identity: Arc<dyn identity::Identity>,
    /// The person's tool server connections (`connections.*`, shell only).
    pub connections: Arc<dyn connections::Connections>,
    /// The person's Isonomic Account (`account.*`, shell only).
    pub account: Arc<dyn account::Account>,
    /// The Capsule's backup (`backup.*`, shell only).
    pub backup: Arc<dyn backup::Backup>,
    /// The account's wallet (`wallet.*`: an app asks, the window decides).
    pub wallet: Arc<dyn wallet::Wallet>,
}

/// Accept connections until the task is dropped.
pub async fn serve(socket: EngineSocket, system: Arc<dyn System>, services: Arc<Services>) {
    serve_until(socket, system, services, std::future::pending()).await;
}

/// What is left of the sockets once they no longer accept: the lock
/// that keeps this engine the only one on its Capsule. Hold it until
/// everything has stopped, so no second engine starts on services that
/// are still shutting down.
pub struct EngineLock(#[allow(dead_code)] std::fs::File);

/// Accept connections until `stop` resolves. From then on no new
/// connection is accepted; the ones already open go on being served, so a
/// client still hears how its work ended. Served under the engine's
/// default [`Limits`].
pub async fn serve_until(
    socket: EngineSocket,
    system: Arc<dyn System>,
    services: Arc<Services>,
    stop: impl std::future::Future<Output = ()>,
) -> EngineLock {
    serve_limited(socket, system, services, Limits::default(), stop).await
}

/// [`serve_until`] under the given `limits`, which both sockets share. A
/// connection past `limits.connections` is sent one `too_large` error and
/// closed, unless it came to the window socket and takes one of
/// `limits.shell_reserve` places kept for the shell: then it is served if
/// its first request is the shell's, and otherwise answered `too_large`
/// and closed.
pub async fn serve_limited(
    socket: EngineSocket,
    system: Arc<dyn System>,
    services: Arc<Services>,
    limits: Limits,
    stop: impl std::future::Future<Output = ()>,
) -> EngineLock {
    let EngineSocket {
        listener,
        window,
        _lock,
    } = socket;
    let shared = limits::Shared::new(limits);
    tokio::pin!(stop);
    loop {
        let (accepted, origin) = tokio::select! {
            _ = &mut stop => break,
            accepted = window.accept() => (accepted, Origin::Window),
            accepted = listener.accept() => (accepted, Origin::EngineSocket),
        };
        match accepted {
            Ok((stream, _)) => {
                // Only the window can be the shell, so only it may use the
                // places kept for the shell.
                let slot = match origin {
                    Origin::Window => shared.admit(),
                    _ => shared.admit_ordinary(),
                };
                let Some(slot) = slot else {
                    refuse(&stream, shared.full());
                    continue;
                };
                tokio::spawn(conn::handle(
                    stream,
                    origin,
                    Arc::clone(&system),
                    Arc::clone(&services),
                    Arc::clone(&shared),
                    slot,
                ));
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
    drop((window, listener));
    EngineLock(_lock)
}

/// Tell a connection past the limit why it is closed, in one frame, without
/// waiting on its peer; then drop it.
fn refuse(stream: &tokio::net::UnixStream, text: String) {
    let message = writer::error(0, isonomic_proto::ErrorCode::TooLarge, text);
    if let Ok(frame) = isonomic_proto::frame::encode(&message) {
        let _ = stream.try_write(&frame);
    }
}
