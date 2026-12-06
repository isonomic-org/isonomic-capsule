// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A small pool of connections for each role, under one limit for all.
//!
//! Every statement runs on a connection logged in as its caller's role, so
//! connections are kept by role. The pools are locked only to take or give
//! back a connection, never while waiting for one or opening one: an app
//! whose statement is slow holds its own role's connections and nobody
//! else's. Within a role, up to [`PER_ROLE`] statements run at once, each
//! on its own connection; the next one waits its turn.
//!
//! The database's connection limit is shared by every app, so the pools
//! never have more than [`MAX_OPEN`] connections open between them, well
//! under the limit the server is started with. A role that needs one more
//! at the limit closes the connection that has been idle longest, whoever
//! it belongs to, and waits only when every connection is out. An idle
//! connection is also closed once it has gone unused for [`IDLE_FOR`]:
//! the next call by any app closes it, so an app that has gone quiet does
//! not keep its connections for as long as the engine runs.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

/// Connections a role may have open at once. Small on purpose: the
/// database's connection limit is shared by every app.
pub(crate) const PER_ROLE: usize = 2;

/// Connections open at once, over every role. The server is started with
/// room for more than twice this (the supervisor's `MAX_CONNECTIONS`).
pub const MAX_OPEN: usize = 40;

/// How long a connection may sit unused before it is closed.
pub(crate) const IDLE_FOR: Duration = Duration::from_secs(300);

/// What the pool needs to know of a connection.
pub(crate) trait Pooled {
    /// The connection is gone and must not be handed out again.
    fn closed(&self) -> bool;
}

/// Time since the pools were made. Injected, so tests move it themselves.
pub(crate) type Elapsed = Box<dyn Fn() -> Duration + Send + Sync>;

/// The limits the pools keep.
pub(crate) struct Limits {
    pub per_role: usize,
    pub max_open: usize,
    pub idle_for: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_role: PER_ROLE,
            max_open: MAX_OPEN,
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

struct State<C> {
    roles: HashMap<String, Role<C>>,
    /// Connections open or being opened, idle ones included.
    open: usize,
}

struct Shared<C> {
    limits: Limits,
    elapsed: Elapsed,
    state: Mutex<State<C>>,
    /// Told whenever a connection comes back or is closed.
    freed: Notify,
}

/// Every role's pool.
pub(crate) struct Pools<C>(Arc<Shared<C>>);

/// A connection out of its pool; it goes back when this is dropped.
pub(crate) struct Lease<C: Pooled> {
    conn: Option<C>,
    role: String,
    shared: Arc<Shared<C>>,
    _turn: OwnedSemaphorePermit,
}

/// What a role that has its turn does next.
enum Next<C> {
    /// Use this one, idle until now.
    Kept(C),
    /// Open one: its place under the limit is taken.
    Open,
    /// Every connection is out: wait for one to come back.
    Wait,
}

/// A place under the limit, held while its connection is being opened and
/// given up if that fails or is abandoned.
struct Place<'a, C>(Option<&'a Shared<C>>);

impl<C> Drop for Place<'_, C> {
    fn drop(&mut self) {
        if let Some(shared) = self.0.take() {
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
    fn turns(&self, role: &str) -> Arc<Semaphore> {
        let mut state = self.lock();
        if let Some(found) = state.roles.get(role) {
            return Arc::clone(&found.turns);
        }
        let turns = Arc::new(Semaphore::new(self.limits.per_role));
        let made = Role {
            turns: Arc::clone(&turns),
            idle: Vec::new(),
        };
        state.roles.insert(role.to_string(), made);
        turns
    }

    fn next(&self, role: &str) -> Next<C> {
        let now = (self.elapsed)();
        let mut state = self.lock();
        // Close what the server dropped and what has sat unused too long.
        let mut gone = 0;
        for pool in state.roles.values_mut() {
            let before = pool.idle.len();
            pool.idle.retain(|(conn, since)| {
                !conn.closed() && now.saturating_sub(*since) < self.limits.idle_for
            });
            gone += before - pool.idle.len();
        }
        state.open -= gone;
        if let Some((conn, _)) = state.roles.get_mut(role).and_then(|r| r.idle.pop()) {
            return Next::Kept(conn);
        }
        if state.open < self.limits.max_open {
            state.open += 1;
            return Next::Open;
        }
        // At the limit: the connection idle longest gives up its place.
        let longest = state
            .roles
            .values_mut()
            .filter(|r| !r.idle.is_empty())
            .min_by_key(|r| r.idle[0].1);
        match longest {
            Some(pool) => {
                pool.idle.remove(0);
                Next::Open
            }
            None => Next::Wait,
        }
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
                max_open: limits.max_open.max(1),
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

    /// A connection for `role`: an idle one that is still open, else one
    /// made by `open`, once the role has a turn free and there is a place
    /// under the limit.
    pub(crate) async fn lease<E, F>(
        &self,
        role: &str,
        open: impl FnOnce() -> F,
    ) -> Result<Lease<C>, E>
    where
        F: Future<Output = Result<C, E>>,
    {
        let shared = &self.0;
        let turn = shared.turns(role).acquire_owned().await;
        // The semaphore is never closed.
        let turn = turn.unwrap_or_else(|_| unreachable!("the pool's semaphore is never closed"));
        let kept = loop {
            // Listening before looking, so a connection given back in
            // between is not missed.
            let freed = shared.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            match shared.next(role) {
                Next::Kept(conn) => break Some(conn),
                Next::Open => break None,
                Next::Wait => freed.await,
            }
        };
        let conn = match kept {
            Some(conn) => conn,
            None => {
                let mut place = Place(Some(shared.as_ref()));
                let conn = open().await?;
                place.0 = None;
                conn
            }
        };
        Ok(Lease {
            conn: Some(conn),
            role: role.to_string(),
            shared: Arc::clone(shared),
            _turn: turn,
        })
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
        let now = (self.shared.elapsed)();
        let mut state = self.shared.lock();
        match self.conn.take().filter(|c| !c.closed()) {
            Some(conn) => match state.roles.get_mut(&self.role) {
                Some(pool) => pool.idle.push((conn, now)),
                None => state.open -= 1,
            },
            None => state.open -= 1,
        }
        drop(state);
        self.shared.freed.notify_waiters();
    }
}

#[cfg(test)]
#[path = "pool_tests.rs"]
mod tests;
