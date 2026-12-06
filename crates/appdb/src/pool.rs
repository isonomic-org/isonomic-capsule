// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A small pool of connections for each role.
//!
//! Every statement runs on a connection logged in as its caller's role, so
//! connections are kept by role. The map of roles is locked only to look
//! one up, never while waiting for a connection or opening one: an app
//! whose statement is slow holds its own role's connections and nobody
//! else's. Within a role, up to [`PER_ROLE`] statements run at once, each
//! on its own connection; the next one waits its turn.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Connections a role may have open at once. Small on purpose: the
/// database's connection limit is shared by every app.
pub(crate) const PER_ROLE: usize = 2;

/// What the pool needs to know of a connection.
pub(crate) trait Pooled {
    /// The connection is gone and must not be handed out again.
    fn closed(&self) -> bool;
}

struct Pool<C> {
    /// One permit for each connection that may be out.
    turns: Arc<Semaphore>,
    /// Open connections nobody is using, the last used on top.
    idle: Mutex<Vec<C>>,
}

/// Every role's pool.
pub(crate) struct Pools<C> {
    per_role: usize,
    by_role: Mutex<HashMap<String, Arc<Pool<C>>>>,
}

/// A connection out of its pool; it goes back when this is dropped.
pub(crate) struct Lease<C: Pooled> {
    conn: Option<C>,
    pool: Arc<Pool<C>>,
    _turn: OwnedSemaphorePermit,
}

impl<C: Pooled> Pools<C> {
    pub(crate) fn new(per_role: usize) -> Self {
        Self {
            per_role: per_role.max(1),
            by_role: Mutex::new(HashMap::new()),
        }
    }

    fn pool(&self, role: &str) -> Arc<Pool<C>> {
        let mut by_role = self.by_role.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(pool) = by_role.get(role) {
            return Arc::clone(pool);
        }
        let pool = Arc::new(Pool {
            turns: Arc::new(Semaphore::new(self.per_role)),
            idle: Mutex::new(Vec::new()),
        });
        by_role.insert(role.to_string(), Arc::clone(&pool));
        pool
    }

    /// A connection for `role`: an idle one that is still open, else one
    /// made by `open`, once the role has a turn free.
    pub(crate) async fn lease<E, F>(
        &self,
        role: &str,
        open: impl FnOnce() -> F,
    ) -> Result<Lease<C>, E>
    where
        F: Future<Output = Result<C, E>>,
    {
        let pool = self.pool(role);
        let turn = Arc::clone(&pool.turns).acquire_owned().await;
        // The semaphore is never closed.
        let turn = turn.unwrap_or_else(|_| unreachable!("the pool's semaphore is never closed"));
        let kept = loop {
            let top = pool.idle.lock().unwrap_or_else(|p| p.into_inner()).pop();
            match top {
                Some(conn) if conn.closed() => continue,
                other => break other,
            }
        };
        let conn = match kept {
            Some(conn) => conn,
            None => open().await?,
        };
        Ok(Lease {
            conn: Some(conn),
            pool,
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
        if let Some(conn) = self.conn.take().filter(|c| !c.closed()) {
            let mut idle = self.pool.idle.lock().unwrap_or_else(|p| p.into_inner());
            idle.push(conn);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::Poll;

    use super::*;

    struct Fake {
        number: usize,
        closed: Arc<AtomicBool>,
    }

    impl Pooled for Fake {
        fn closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }
    }

    #[derive(Default)]
    struct Opener(AtomicUsize);

    impl Opener {
        async fn open(&self) -> Result<Fake, &'static str> {
            Ok(Fake {
                number: self.0.fetch_add(1, Ordering::SeqCst),
                closed: Arc::default(),
            })
        }

        fn opened(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Whether `future` is still waiting after one poll.
    async fn waits<T>(future: &mut std::pin::Pin<Box<impl Future<Output = T>>>) -> bool {
        std::future::poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx).is_pending())).await
    }

    #[tokio::test]
    async fn a_busy_role_holds_up_only_itself() {
        let pools = Pools::new(2);
        let opener = Opener::default();
        // One app has both its connections out, on slow statements.
        let first = pools.lease("slow", || opener.open()).await.unwrap();
        let second = pools.lease("slow", || opener.open()).await.unwrap();
        let mut third = Box::pin(pools.lease("slow", || opener.open()));
        assert!(waits(&mut third).await, "a third statement waits its turn");

        // Another app is served at once, while the third still waits.
        let other = pools.lease("quick", || opener.open()).await.unwrap();
        assert_eq!(other.number, 2);
        assert!(waits(&mut third).await);

        // A connection given back goes to the one waiting; none is opened.
        drop(first);
        let third = third.await.unwrap();
        assert_eq!(third.number, 0);
        assert_eq!(opener.opened(), 3);
        drop((second, third, other));
    }

    #[tokio::test]
    async fn the_connection_last_used_is_used_again() {
        let pools = Pools::new(2);
        let opener = Opener::default();
        let a = pools.lease("r", || opener.open()).await.unwrap();
        let b = pools.lease("r", || opener.open()).await.unwrap();
        drop(a);
        drop(b);
        assert_eq!(pools.lease("r", || opener.open()).await.unwrap().number, 1);
        assert_eq!(opener.opened(), 2);
    }

    #[tokio::test]
    async fn a_closed_connection_is_dropped_and_replaced() {
        let pools = Pools::new(2);
        let opener = Opener::default();
        // Closed while idle.
        let lease = pools.lease("r", || opener.open()).await.unwrap();
        let closed = Arc::clone(&lease.closed);
        drop(lease);
        closed.store(true, Ordering::SeqCst);
        let lease = pools.lease("r", || opener.open()).await.unwrap();
        assert_eq!(lease.number, 1);
        // Closed while out: it does not go back.
        lease.closed.store(true, Ordering::SeqCst);
        drop(lease);
        assert_eq!(pools.lease("r", || opener.open()).await.unwrap().number, 2);
    }

    #[tokio::test]
    async fn a_failed_open_gives_its_turn_back() {
        let pools: Pools<Fake> = Pools::new(1);
        let failed = pools.lease("r", || async { Err("down") }).await;
        assert_eq!(failed.err(), Some("down"));
        let opener = Opener::default();
        assert!(pools.lease("r", || opener.open()).await.is_ok());
    }
}
