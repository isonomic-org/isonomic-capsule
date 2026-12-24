// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's way down: the signals that ask for it, and the order
//! everything stops in.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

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

/// One step of the way down.
pub type Step = Pin<Box<dyn Future<Output = ()> + Send>>;

/// How long each step of the way down may take. A step that is still
/// going at its limit is left behind and said so in the log, and the
/// steps after it run: one stuck step never keeps the rest from
/// happening. Every child the engine started is in a process group with
/// its own guardian, which ends it when the engine exits.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The agents host: cancel the turns, write their events.
    pub agents: Duration,
    /// The model workers: each has a five second grace.
    pub models: Duration,
    /// A start of the services that is still running. At the limit the
    /// start is given up, and what it started is stopped.
    pub start: Duration,
    /// The services, by tier: each has a fifteen second grace.
    pub services: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            agents: Duration::from_secs(10),
            models: Duration::from_secs(30),
            start: Duration::from_secs(30),
            services: Duration::from_secs(60),
        }
    }
}

/// Run `step` for at most `limit`; `false`, and a line in the log, when it
/// was still going then.
async fn within(limit: Duration, what: &str, step: impl Future) -> bool {
    let done = tokio::time::timeout(limit, step).await.is_ok();
    if !done {
        let seconds = limit.as_secs();
        log(format!(
            "shutdown: {what} did not finish in {seconds} s; going on without it"
        ));
    }
    done
}

/// How long work a step left behind on a blocking thread, such as a write
/// to the registry, may still take once everything has stopped.
pub const LEFTOVER_WORK: Duration = Duration::from_secs(5);

/// End the runtime and return, after at most `limit`. Without it the
/// runtime's end waits for every blocking call, so one that never returns
/// would keep a stopped engine's process alive.
pub fn leave(runtime: tokio::runtime::Runtime, limit: Duration) {
    runtime.shutdown_timeout(limit);
}

/// The running engine's parts, as shutdown needs them. `L` is the
/// single-engine lock the accept loop hands back.
pub struct Running<L> {
    /// Ends the broker's accept loop.
    pub closing: oneshot::Sender<()>,
    /// The broker's accept loop; it ends as soon as it is told to.
    pub server: JoinHandle<L>,
    /// The agents host's shutdown.
    pub agents: Step,
    /// The model gateway's shutdown.
    pub models: Step,
    /// The start of tiers 0 and 1, which may still be running.
    pub starting: JoinHandle<()>,
    /// The services' shutdown, by tier.
    pub services: Step,
    /// The files of the sockets it serves.
    pub sockets: Vec<PathBuf>,
    pub limits: Limits,
}

impl<L> Running<L> {
    /// Stop everything, in order: no new connections; the agents host
    /// cancels its turns and writes their events down; the model workers;
    /// the services, by tier; then the socket files. Nothing a client was
    /// told is done is lost on the way, and each step has its limit, so
    /// the socket files are always removed.
    pub async fn shut_down(mut self) {
        let limits = self.limits;
        let _ = self.closing.send(());
        // Held to the end: no second engine starts on this Capsule while
        // its services are still stopping.
        let lock = self.server.await;
        log("shutdown: no new connections");
        if within(limits.agents, "the agents host", self.agents).await {
            log("shutdown: turns cancelled and their events written");
        }
        if within(limits.models, "the model workers", self.models).await {
            log("shutdown: model workers stopped");
        }
        // A service is stopped only once its start has settled: stopping
        // one whose start has not begun yet would leave it running.
        if !self.starting.is_finished() {
            log("shutdown: waiting for the services' start to settle");
        }
        if !within(limits.start, "the services' start", &mut self.starting).await {
            // Given up, so it starts nothing more; then nothing it left
            // half done is in the way of stopping what it did start.
            self.starting.abort();
            let _ = self.starting.await;
        }
        if within(limits.services, "the services' stop", self.services).await {
            log("shutdown: services stopped");
        }
        for socket in &self.sockets {
            let _ = std::fs::remove_file(socket);
        }
        drop(lock);
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
