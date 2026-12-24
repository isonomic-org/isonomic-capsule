// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How much the engine's sockets serve at once, together. Each limit keeps one client,
//! or one app, from holding more than its share of the engine's memory,
//! tasks and threads. A request over a limit is answered `too_large` with
//! the limit in its message, and the connection goes on; a connection over
//! the total is told so in one frame and closed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use isonomic_proto::MAX_FRAME_BYTES;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Connections open at once, all callers together, not counting the
/// shell's reserve.
pub const MAX_CONNECTIONS: usize = 256;
/// Places beyond [`MAX_CONNECTIONS`] kept for the shell: a connection that
/// arrives on the window socket when every other place is taken may stay
/// only if its first request is the shell's (sent with no token), so the
/// window can always connect again.
pub const SHELL_RESERVE: usize = 4;
/// Connections at once that act for any one app (that have sent its token).
pub const MAX_CONNECTIONS_PER_APP: usize = 32;
/// Open subscriptions one caller may hold on one connection: status feeds,
/// event listeners, live queries, session streams, model streams and
/// downloads together. Each caller counts apart: the shell, and each app
/// by the token it calls with, so apps sharing the window's connection
/// never use up the shell's subscriptions, or each other's.
pub const MAX_SUBSCRIPTIONS_PER_CALLER: usize = 128;
/// Live queries one caller may hold on one connection; each runs again
/// after every write. Counted per caller like the subscriptions.
pub const MAX_LIVE_QUERIES_PER_CALLER: usize = 32;
/// Once a message's first byte has arrived, the time all of it may take.
pub const FRAME_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Bytes of replies and events a connection may have waiting for its
/// peer to read: eight frames of the largest size.
pub const OUTBOX_BYTES: usize = 8 * (MAX_FRAME_BYTES + 4);
/// Blob calls worked on at once, all connections together. Further calls
/// wait their turn without holding a thread.
pub const MAX_BLOB_CALLS: usize = 4;

/// The limits the engine's sockets serve under. [`Default`] is the engine's
/// constants above; tests choose small ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub connections: usize,
    pub shell_reserve: usize,
    pub connections_per_app: usize,
    pub subscriptions_per_caller: usize,
    pub live_queries_per_caller: usize,
    pub frame_read_timeout: Duration,
    pub outbox_bytes: usize,
    pub blob_calls: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: MAX_CONNECTIONS,
            shell_reserve: SHELL_RESERVE,
            connections_per_app: MAX_CONNECTIONS_PER_APP,
            subscriptions_per_caller: MAX_SUBSCRIPTIONS_PER_CALLER,
            live_queries_per_caller: MAX_LIVE_QUERIES_PER_CALLER,
            frame_read_timeout: FRAME_READ_TIMEOUT,
            outbox_bytes: OUTBOX_BYTES,
            blob_calls: MAX_BLOB_CALLS,
        }
    }
}

/// What every connection of the engine's sockets shares to keep to the limits.
pub(crate) struct Shared {
    pub(crate) limits: Limits,
    pub(crate) connections: Arc<Semaphore>,
    /// The places kept for the shell; see [`SHELL_RESERVE`].
    pub(crate) shell_reserve: Arc<Semaphore>,
    pub(crate) blob_calls: Semaphore,
    per_app: Mutex<HashMap<String, usize>>,
}

/// A connection's place, given back when it ends.
pub(crate) struct Slot {
    _permit: OwnedSemaphorePermit,
    /// Taken from the shell's reserve: the connection stays only if its
    /// first request is the shell's.
    pub(crate) shell_only: bool,
}

impl Shared {
    /// A place for a new connection: an ordinary one, or else one of the
    /// shell's reserve; `None` when both are full.
    pub(crate) fn admit(&self) -> Option<Slot> {
        if let Some(slot) = self.admit_ordinary() {
            return Some(slot);
        }
        let permit = Arc::clone(&self.shell_reserve).try_acquire_owned().ok()?;
        Some(Slot {
            _permit: permit,
            shell_only: true,
        })
    }

    /// An ordinary place, never one of the shell's reserve: for a
    /// connection that cannot be the shell's.
    pub(crate) fn admit_ordinary(&self) -> Option<Slot> {
        let permit = Arc::clone(&self.connections).try_acquire_owned().ok()?;
        Some(Slot {
            _permit: permit,
            shell_only: false,
        })
    }

    /// Why a connection past the limit is closed.
    pub(crate) fn full(&self) -> String {
        let most = self.limits.connections;
        format!("the engine serves at most {most} connections at once; close one first")
    }

    pub(crate) fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            connections: Arc::new(Semaphore::new(limits.connections.max(1))),
            shell_reserve: Arc::new(Semaphore::new(limits.shell_reserve)),
            blob_calls: Semaphore::new(limits.blob_calls.max(1)),
            per_app: Mutex::new(HashMap::new()),
            limits,
        })
    }

    /// Count one more connection for `app`; `false`, and nothing counted,
    /// when the app already has its most.
    pub(crate) fn join_app(&self, app: &str) -> bool {
        let mut per_app = self.per_app.lock().unwrap_or_else(|p| p.into_inner());
        let count = per_app.entry(app.to_string()).or_default();
        if *count >= self.limits.connections_per_app {
            return false;
        }
        *count += 1;
        true
    }

    /// One connection for `app` has ended.
    pub(crate) fn leave_app(&self, app: &str) {
        let mut per_app = self.per_app.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(count) = per_app.get_mut(app) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                per_app.remove(app);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_counted_up_to_its_most_and_released() {
        let shared = Shared::new(Limits {
            connections_per_app: 2,
            ..Limits::default()
        });
        assert!(shared.join_app("com.isonomic.a"));
        assert!(shared.join_app("com.isonomic.a"));
        assert!(!shared.join_app("com.isonomic.a"));
        // Another app has its own count.
        assert!(shared.join_app("com.isonomic.b"));
        shared.leave_app("com.isonomic.a");
        assert!(shared.join_app("com.isonomic.a"));
    }

    #[test]
    fn the_reserve_is_taken_only_once_the_others_are_full() {
        let shared = Shared::new(Limits {
            connections: 1,
            shell_reserve: 1,
            ..Limits::default()
        });
        let first = shared.admit().unwrap();
        assert!(!first.shell_only);
        let second = shared.admit().unwrap();
        assert!(second.shell_only);
        assert!(shared.admit_ordinary().is_none());
        assert!(shared.admit().is_none());
        drop(first);
        assert!(!shared.admit().unwrap().shell_only);
    }

    #[test]
    fn the_outbox_holds_at_least_one_whole_frame() {
        let limits = Limits::default();
        assert!(limits.outbox_bytes > MAX_FRAME_BYTES + 4);
        assert!(limits.live_queries_per_caller <= limits.subscriptions_per_caller);
        assert!(limits.shell_reserve > 0);
    }
}
