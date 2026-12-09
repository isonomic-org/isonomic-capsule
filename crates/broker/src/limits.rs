// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How much one engine socket serves at once. Each limit keeps one client,
//! or one app, from holding more than its share of the engine's memory,
//! tasks and threads. A request over a limit is answered `too_large` with
//! the limit in its message, and the connection goes on; a connection over
//! the total is told so in one frame and closed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use isonomic_proto::MAX_FRAME_BYTES;
use tokio::sync::Semaphore;

/// Connections open at once, all callers together.
pub const MAX_CONNECTIONS: usize = 256;
/// Connections at once that act for any one app (that have sent its token).
pub const MAX_CONNECTIONS_PER_APP: usize = 32;
/// Open subscriptions on one connection: status feeds, event listeners,
/// live queries, session streams, model streams and downloads together.
pub const MAX_SUBSCRIPTIONS_PER_CONNECTION: usize = 128;
/// Live queries on one connection; each runs again after every write.
pub const MAX_LIVE_QUERIES_PER_CONNECTION: usize = 32;
/// Once a message's first byte has arrived, the time all of it may take.
pub const FRAME_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Bytes of replies and events a connection may have waiting for its
/// peer to read: eight frames of the largest size.
pub const OUTBOX_BYTES: usize = 8 * (MAX_FRAME_BYTES + 4);
/// Blob calls worked on at once, all connections together. Further calls
/// wait their turn without holding a thread.
pub const MAX_BLOB_CALLS: usize = 4;

/// The limits one engine socket serves under. [`Default`] is the engine's
/// constants above; tests choose small ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub connections: usize,
    pub connections_per_app: usize,
    pub subscriptions_per_connection: usize,
    pub live_queries_per_connection: usize,
    pub frame_read_timeout: Duration,
    pub outbox_bytes: usize,
    pub blob_calls: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: MAX_CONNECTIONS,
            connections_per_app: MAX_CONNECTIONS_PER_APP,
            subscriptions_per_connection: MAX_SUBSCRIPTIONS_PER_CONNECTION,
            live_queries_per_connection: MAX_LIVE_QUERIES_PER_CONNECTION,
            frame_read_timeout: FRAME_READ_TIMEOUT,
            outbox_bytes: OUTBOX_BYTES,
            blob_calls: MAX_BLOB_CALLS,
        }
    }
}

/// What every connection of one socket shares to keep to the limits.
pub(crate) struct Shared {
    pub(crate) limits: Limits,
    pub(crate) connections: Arc<Semaphore>,
    pub(crate) blob_calls: Semaphore,
    per_app: Mutex<HashMap<String, usize>>,
}

impl Shared {
    pub(crate) fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            connections: Arc::new(Semaphore::new(limits.connections.max(1))),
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
    fn the_outbox_holds_at_least_one_whole_frame() {
        let limits = Limits::default();
        assert!(limits.outbox_bytes > MAX_FRAME_BYTES + 4);
        assert!(limits.live_queries_per_connection <= limits.subscriptions_per_connection);
    }
}
