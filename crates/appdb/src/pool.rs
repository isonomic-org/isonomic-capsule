// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A small pool of connections for each role in each database, under one
//! limit for all.
//!
//! Every statement runs on a connection logged in as its caller's role, to
//! the database its schema lives in, so connections are kept by role and
//! database: one [`Key`]. Below, "a role" is a role in one database. The
//! pools are locked only to take or give back a connection, never while
//! waiting for one or opening one: an app whose statement is slow holds
//! its own role's connections and nobody else's. Within a role, up to
//! [`PER_ROLE`] statements run at once, each on its own connection; the
//! next one waits its turn.
//!
//! The database's connection limit is shared by every app, so the pools
//! never have more than [`MAX_OPEN`] connections open between them, well
//! under the limit the server is started with. A role that needs one more
//! at the limit closes the connection that has been idle longest, whoever
//! it belongs to, and waits only when every connection is out. An idle
//! connection is also closed once it has gone unused for [`IDLE_FOR`]:
//! the next call by any app closes it, so an app that has gone quiet does
//! not keep its connections for as long as the engine runs.
//!
//! A connection keeps its place under the limit until it has closed on
//! the server, not only until the pool lets go of it: each one carries a
//! [`Slot`] that is given up only then. A role that closes an idle one to
//! make room waits for that close before it opens its own.
//!
//! The engine's own connections (setting apps up, the window's) have
//! [`RESERVED`] places the apps cannot take, so apps whose statements hold
//! every connection they may have never keep those out.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

/// Connections a role may have open at once. Small on purpose: the
/// database's connection limit is shared by every app.
pub(crate) const PER_ROLE: usize = 2;

/// Connections open at once, over every role. The server is started with
/// room for more than twice this (the supervisor's `MAX_CONNECTIONS`).
pub const MAX_OPEN: usize = 40;

/// Places under [`MAX_OPEN`] only the engine's own roles may take.
pub const RESERVED: usize = 2 * PER_ROLE;

/// How long a connection may sit unused before it is closed.
pub(crate) const IDLE_FOR: Duration = Duration::from_secs(300);

/// What the pool needs to know of a connection.
pub(crate) trait Pooled {
    /// The connection is gone, or is in a state no other call may
    /// inherit, and must not be handed out again.
    fn closed(&self) -> bool;
}

/// Time since the pools were made. Injected, so tests move it themselves.
pub(crate) type Elapsed = Box<dyn Fn() -> Duration + Send + Sync>;

/// The limits the pools keep.
pub(crate) struct Limits {
    pub per_role: usize,
    pub max_open: usize,
    /// Of `max_open`, the places kept for the engine's own roles.
    pub reserved: usize,
    pub idle_for: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_role: PER_ROLE,
            max_open: MAX_OPEN,
            reserved: RESERVED,
            idle_for: IDLE_FOR,
        }
    }
}

struct Role<C> {
    /// One permit for each of the role's connections that may be out.
    turns: Arc<Semaphore>,
    /// Open connections nobody is using, with when each was given back:
    /// the last used on top, the longest idle first.
    idle: Vec<(C, Duration)>,
}

/// Whose connections a pool keeps: a role, in one database.
pub(crate) type Key = (String, String);

struct State<C> {
    roles: HashMap<Key, Role<C>>,
    /// Connections open, being opened or still closing, idle ones
    /// included: one for each [`Slot`] held.
    open: usize,
}

struct Shared<C> {
    limits: Limits,
    elapsed: Elapsed,
    state: Mutex<State<C>>,
    /// Told whenever a connection comes back or has closed.
    freed: Notify,
}

/// Every role's pool.
pub(crate) struct Pools<C>(Arc<Shared<C>>);

/// A connection out of its pool; it goes back when this is dropped.
pub(crate) struct Lease<C: Pooled> {
    conn: Option<C>,
    role: Key,
    shared: Arc<Shared<C>>,
    _turn: OwnedSemaphorePermit,
}

/// What a role that has its turn does next.
enum Next<C> {
    /// Use this one, idle until now.
    Kept(C),
    /// Open one: its place under the limit is taken.
    Open,
    /// Every connection is out, or one is closing to make room: wait for
    /// one to come back or close.
    Wait,
}

/// A place under the limit. Whoever opens a connection keeps it for as
/// long as the connection is open on the server, and drops it once the
/// connection has closed; dropped early, when the open fails or is
/// abandoned, it gives the place back at once.
pub(crate) struct Slot<C>(Weak<Shared<C>>);

impl<C> Drop for Slot<C> {
    fn drop(&mut self) {
        if let Some(shared) = self.0.upgrade() {
            shared.lock().open -= 1;
            shared.freed.notify_waiters();
        }
    }
}

impl<C> Shared<C> {
    fn lock(&self) -> MutexGuard<'_, State<C>> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl<C: Pooled> Shared<C> {
    fn turns(&self, role: &Key) -> Arc<Semaphore> {
        let mut state = self.lock();
        if let Some(found) = state.roles.get(role) {
            return Arc::clone(&found.turns);
        }
        let turns = Arc::new(Semaphore::new(self.limits.per_role));
        let made = Role {
            turns: Arc::clone(&turns),
            idle: Vec::new(),
        };
        state.roles.insert(role.clone(), made);
        turns
    }

    /// What `role` does next, and the connections to close, which the
    /// caller drops once the lock is let go: a connection's place is given
    /// back under the same lock.
    fn next(&self, role: &Key, engine: bool) -> (Next<C>, Vec<C>) {
        let now = (self.elapsed)();
        let mut state = self.lock();
        // Close what the server dropped and what has sat unused too long.
        let mut closing = Vec::new();
        for pool in state.roles.values_mut() {
            let (keep, gone) =
                std::mem::take(&mut pool.idle)
                    .into_iter()
                    .partition(|(conn, since)| {
                        !conn.closed() && now.saturating_sub(*since) < self.limits.idle_for
                    });
            pool.idle = keep;
            closing.extend(gone.into_iter().map(|(conn, _)| conn));
        }
        if let Some((conn, _)) = state.roles.get_mut(role).and_then(|r| r.idle.pop()) {
            return (Next::Kept(conn), closing);
        }
        let limit = match engine {
            true => self.limits.max_open,
            false => self.limits.max_open - self.limits.reserved,
        };
        if state.open < limit {
            state.open += 1;
            return (Next::Open, closing);
        }
        // At the limit: the connection idle longest closes, and its place
        // is taken once it has.
        let longest = state
            .roles
            .values_mut()
            .filter(|r| !r.idle.is_empty())
            .min_by_key(|r| r.idle[0].1);
        if let Some(pool) = longest {
            closing.push(pool.idle.remove(0).0);
        }
        (Next::Wait, closing)
    }
}

impl<C: Pooled> Pools<C> {
    /// Pools under the usual limits, on the system's clock.
    pub(crate) fn new() -> Self {
        let made = Instant::now();
        Self::with(Limits::default(), Box::new(move || made.elapsed()))
    }

    pub(crate) fn with(limits: Limits, elapsed: Elapsed) -> Self {
        let per_role = limits.per_role.max(1);
        Self(Arc::new(Shared {
            limits: Limits {
                per_role,
                // Room for every role to make progress.
                max_open: limits.max_open.max(1 + limits.reserved),
                reserved: limits.reserved,
                idle_for: limits.idle_for,
            },
            elapsed,
            state: Mutex::new(State {
                roles: HashMap::new(),
                open: 0,
            }),
            freed: Notify::new(),
        }))
    }

    /// A connection for `role` in `database`: an idle one that is still
    /// open, else one made by `open`, once the role has a turn free and
    /// there is a place under the limit. `engine` roles may take the
    /// reserved places. `open` is given the place: it keeps it until the
    /// connection it makes has closed.
    pub(crate) async fn lease<E, F>(
        &self,
        role: &str,
        database: &str,
        engine: bool,
        open: impl FnOnce(Slot<C>) -> F,
    ) -> Result<Lease<C>, E>
    where
        F: Future<Output = Result<C, E>>,
    {
        let shared = &self.0;
        let role: Key = (role.to_string(), database.to_string());
        let turn = shared.turns(&role).acquire_owned().await;
        // The semaphore is never closed.
        let turn = turn.unwrap_or_else(|_| unreachable!("the pool's semaphore is never closed"));
        let kept = loop {
            // Listening before looking, so a connection given back in
            // between is not missed.
            let freed = shared.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            let (next, closing) = shared.next(&role, engine);
            drop(closing);
            match next {
                Next::Kept(conn) => break Some(conn),
                Next::Open => break None,
                Next::Wait => freed.await,
            }
        };
        let conn = match kept {
            Some(conn) => conn,
            None => open(Slot(Arc::downgrade(shared))).await?,
        };
        Ok(Lease {
            conn: Some(conn),
            role,
            shared: Arc::clone(shared),
            _turn: turn,
        })
    }

    /// Close every idle connection `role` has, in any database, and keep
    /// none it gives back from now on: the role is being removed. A call
    /// for the role after this starts a pool of its own again.
    ///
    /// The caller stops the app's calls first. Connections still out when
    /// the role is closed keep their turns in the pool that is gone, so a
    /// new pool for the role could briefly have up to twice
    /// [`PER_ROLE`] connections out. They still count under the limit
    /// shared by every role.
    pub(crate) fn close(&self, role: &str) {
        let shared = &self.0;
        let mut state = shared.lock();
        let keys: Vec<Key> = state
            .roles
            .keys()
            .filter(|(r, _)| r == role)
            .cloned()
            .collect();
        let closing: Vec<Role<C>> = keys
            .iter()
            .filter_map(|key| state.roles.remove(key))
            .collect();
        drop(state);
        drop(closing);
        shared.freed.notify_waiters();
    }
}

impl<C: Pooled> std::ops::Deref for Lease<C> {
    type Target = C;

    fn deref(&self) -> &C {
        self.conn.as_ref().expect("held until dropped")
    }
}

impl<C: Pooled> std::ops::DerefMut for Lease<C> {
    fn deref_mut(&mut self) -> &mut C {
        self.conn.as_mut().expect("held until dropped")
    }
}

impl<C: Pooled> Drop for Lease<C> {
    fn drop(&mut self) {
        // Back before the turn is given up, so the next in line finds it.
        // One that must not be used again is closed, out of the lock; its
        // place comes back once it has closed.
        let now = (self.shared.elapsed)();
        let mut state = self.shared.lock();
        let closing = match (self.conn.take(), state.roles.get_mut(&self.role)) {
            (Some(conn), Some(pool)) if !conn.closed() => {
                pool.idle.push((conn, now));
                None
            }
            (conn, _) => conn,
        };
        drop(state);
        drop(closing);
        self.shared.freed.notify_waiters();
    }
}

#[cfg(test)]
#[path = "pool_tests.rs"]
mod tests;
