// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's way down: the signals that ask for it, and the order
//! everything stops in.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::signal::unix::{signal, Signal, SignalKind};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::log;

/// SIGTERM and SIGINT, as requests for an orderly stop. Installed before
/// anything else: from then on neither signal ends the process on its
/// own, and one that arrives while the engine is still starting is kept
/// until the engine waits for it.
pub struct StopSignals {
    terminate: Signal,
    interrupt: Signal,
}

impl StopSignals {
    pub fn install() -> std::io::Result<Self> {
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    /// Wait for either signal; the answer is the line for the log.
    pub async fn received(&mut self) -> &'static str {
        tokio::select! {
            _ = self.terminate.recv() => "received SIGTERM",
            _ = self.interrupt.recv() => "received SIGINT",
        }
    }
}

/// The running engine's parts, as shutdown needs them.
pub struct Running {
    /// Ends the broker's accept loop.
    pub closing: oneshot::Sender<()>,
    /// The broker's accept loop; it hands back the single-engine lock.
    pub server: JoinHandle<broker::EngineLock>,
    pub agents: Arc<agents::EngineAgents>,
    pub gateway: Arc<gateway::Gateway>,
    pub stack: Arc<supervisor::Stack>,
    /// The start of tiers 0 and 1, which may still be running.
    pub starting: JoinHandle<()>,
    pub socket: PathBuf,
}

impl Running {
    /// Stop everything, in order: no new connections; the agents host
    /// cancels its turns and writes their events down; the model workers;
    /// the services, by tier; then the socket file. Nothing a client was
    /// told is done is lost on the way.
    pub async fn shut_down(self) {
        let _ = self.closing.send(());
        // Held to the end: no second engine starts on this Capsule while
        // its services are still stopping.
        let lock = self.server.await;
        log("shutdown: no new connections");
        self.agents.shutdown().await;
        log("shutdown: turns cancelled and their events written");
        self.gateway.shutdown().await;
        // A service is stopped only once its start has settled: stopping
        // one whose start has not begun yet would leave it running.
        if !self.starting.is_finished() {
            log("shutdown: waiting for the services' start to settle");
        }
        let _ = self.starting.await;
        self.stack.shutdown().await;
        log("shutdown: services stopped");
        let _ = std::fs::remove_file(&self.socket);
        drop(lock);
    }
}
