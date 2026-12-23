// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection whose server went away, and trying it again.
//!
//! A ready connection whose session ended (a local server that stopped, a
//! stream that broke off, a session the server no longer knows) is failed
//! with the reason, its tools withdrawn, and published. It is then tried
//! again by itself, as is a remote server that could not be reached or was
//! not able to answer: after [`WAITS`], the last one repeated, until it is
//! ready, removed or connected some other way. A server that answers a
//! request, or was ready for [`STEADY`], starts over from the first wait, so one that stops each time it is
//! started is tried less and less. A refused token or a needed sign-in is
//! the person's to mend and ends the tries; a new connection whose command
//! does not start is not tried again either.

use std::sync::Arc;
use std::time::Duration;

use crate::{lock, Connections, State};

/// How long to wait before each further try.
pub const WAITS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(2 * 60),
    Duration::from_secs(10 * 60),
];

/// How long a server is ready for its earlier losses not to count.
pub const STEADY: Duration = Duration::from_secs(10 * 60);

impl Connections {
    /// The session of attempt `attempt` ended: connection `id` is failed,
    /// saying `why`, and tried again later.
    pub(crate) fn lost(self: &Arc<Self>, id: &str, attempt: u64, why: String) {
        let view = {
            let mut live = lock(&self.live);
            let Some(l) = live
                .iter_mut()
                .find(|l| l.record.id == id && l.attempt == attempt && l.state == State::Ready)
            else {
                return;
            };
            if self.options.clock.monotonic().saturating_sub(l.ready_at) >= STEADY {
                l.tries = 0;
            }
            l.state = State::Failed;
            l.error = Some(why);
            l.session = None;
            l.tools.clear();
            l.view()
        };
        capsule_core::log::line(&format!("connections: {id} lost its server"));
        let _ = self.events.send(view);
        self.try_later(id, attempt);
    }

    /// Connect `id` again after its next wait, unless something else has
    /// connected or removed it by then. The wait does not keep the list.
    pub(crate) fn try_later(self: &Arc<Self>, id: &str, attempt: u64) {
        let wait = {
            let mut live = lock(&self.live);
            let Some(l) = live
                .iter_mut()
                .find(|l| l.record.id == id && l.attempt == attempt)
            else {
                return;
            };
            let wait = WAITS[l.tries.min(WAITS.len() - 1)];
            l.tries += 1;
            wait
        };
        let waited = (self.options.pause)(wait);
        let (list, id) = (Arc::downgrade(self), id.to_string());
        tokio::spawn(async move {
            waited.await;
            let Some(list) = list.upgrade() else {
                return;
            };
            let due = lock(&list.live)
                .iter()
                .any(|l| l.record.id == id && l.attempt == attempt && l.state == State::Failed);
            if due {
                list.connect(id);
            }
        });
    }

    /// A sign-in to connection `id` came to nothing, for `why`. A
    /// connection that became ready meanwhile works without it and stays
    /// so; any other is failed.
    pub(crate) fn not_signed_in(&self, id: &str, why: String) {
        let view = {
            let mut live = lock(&self.live);
            let found = live.iter_mut().find(|l| l.record.id == id);
            let Some(l) = found.filter(|l| l.state != State::Ready) else {
                return;
            };
            l.state = State::Failed;
            l.error = Some(why);
            l.view()
        };
        let _ = self.events.send(view);
    }

    /// Connection `id`'s server answered a request: its next loss is tried
    /// again from the first wait.
    pub(crate) fn answered(&self, id: &str) {
        if let Some(l) = lock(&self.live).iter_mut().find(|l| l.record.id == id) {
            l.tries = 0;
        }
    }
}
