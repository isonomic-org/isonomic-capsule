// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::Poll;

use super::*;
use std::sync::Mutex;

struct Fake {
    number: usize,
    /// Its place, given back when it is dropped, unless the opener keeps
    /// it to give back later: a connection still closing.
    _slot: Option<Slot<Fake>>,
    closed: Arc<AtomicBool>,
    /// Set when the pool lets go of the connection, which closes it.
    dropped: Arc<AtomicBool>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

impl Pooled for Fake {
    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct Opener(AtomicUsize, Mutex<Option<Vec<Slot<Fake>>>>);

impl Opener {
    async fn open(&self, slot: Slot<Fake>) -> Result<Fake, &'static str> {
        let slot = match self.1.lock().unwrap().as_mut() {
            Some(lingering) => {
                lingering.push(slot);
                None
            }
            None => Some(slot),
        };
        Ok(Fake {
            number: self.0.fetch_add(1, Ordering::SeqCst),
            _slot: slot,
            closed: Arc::default(),
            dropped: Arc::default(),
        })
    }

    fn opened(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// Pools of `per_role` connections each and `max_open` in all, closing
/// what is idle for a minute, with the clock the test moves (in seconds).
fn pools(per_role: usize, max_open: usize) -> (Pools<Fake>, Arc<AtomicU64>) {
    let clock = Arc::new(AtomicU64::new(0));
    let read = Arc::clone(&clock);
    let limits = Limits {
        per_role,
        max_open,
        reserved: 0,
        idle_for: Duration::from_secs(60),
    };
    let elapsed = Box::new(move || Duration::from_secs(read.load(Ordering::SeqCst)));
    (Pools::with(limits, elapsed), clock)
}

/// Whether `future` is still waiting after one poll.
async fn waits<T>(future: &mut std::pin::Pin<Box<impl Future<Output = T>>>) -> bool {
    std::future::poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx).is_pending())).await
}

#[tokio::test]
async fn a_busy_role_holds_up_only_itself() {
    let (pools, _) = pools(2, 8);
    let opener = Opener::default();
    // One app has both its connections out, on slow statements.
    let first = pools
        .lease("slow", false, |s| opener.open(s))
        .await
        .unwrap();
    let second = pools
        .lease("slow", false, |s| opener.open(s))
        .await
        .unwrap();
    let mut third = Box::pin(pools.lease("slow", false, |s| opener.open(s)));
    assert!(waits(&mut third).await, "a third statement waits its turn");

    // Another app is served at once, while the third still waits.
    let other = pools
        .lease("quick", false, |s| opener.open(s))
        .await
        .unwrap();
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
    let (pools, _) = pools(2, 8);
    let opener = Opener::default();
    let a = pools.lease("r", false, |s| opener.open(s)).await.unwrap();
    let b = pools.lease("r", false, |s| opener.open(s)).await.unwrap();
    drop(a);
    drop(b);
    assert_eq!(
        pools
            .lease("r", false, |s| opener.open(s))
            .await
            .unwrap()
            .number,
        1
    );
    assert_eq!(opener.opened(), 2);
}

#[tokio::test]
async fn a_closed_connection_is_dropped_and_replaced() {
    let (pools, _) = pools(2, 8);
    let opener = Opener::default();
    // Closed while idle.
    let lease = pools.lease("r", false, |s| opener.open(s)).await.unwrap();
    let closed = Arc::clone(&lease.closed);
    drop(lease);
    closed.store(true, Ordering::SeqCst);
    let lease = pools.lease("r", false, |s| opener.open(s)).await.unwrap();
    assert_eq!(lease.number, 1);
    // Closed while out: it does not go back.
    lease.closed.store(true, Ordering::SeqCst);
    drop(lease);
    assert_eq!(
        pools
            .lease("r", false, |s| opener.open(s))
            .await
            .unwrap()
            .number,
        2
    );
}

#[tokio::test]
async fn a_failed_open_gives_its_turn_back() {
    let (pools, _) = pools(1, 1);
    let failed = pools.lease("r", false, |_| async { Err("down") }).await;
    assert_eq!(failed.err(), Some("down"));
    // And its place under the limit, which is one connection here.
    let opener = Opener::default();
    assert!(pools.lease("r", false, |s| opener.open(s)).await.is_ok());
}

#[tokio::test]
async fn at_the_limit_the_connection_idle_longest_is_closed() {
    let (pools, clock) = pools(2, 3);
    let opener = Opener::default();
    // Three apps have each run a statement, one second apart.
    let mut kept = Vec::new();
    for role in ["a", "b", "c"] {
        let lease = pools.lease(role, false, |s| opener.open(s)).await.unwrap();
        kept.push(Arc::clone(&lease.dropped));
        drop(lease);
        clock.fetch_add(1, Ordering::SeqCst);
    }
    let dropped = |n: usize| kept[n].load(Ordering::SeqCst);
    assert!(!dropped(0) && !dropped(1) && !dropped(2), "all three idle");

    // A fourth app: no place is left, so the longest idle gives up its.
    let fourth = pools.lease("d", false, |s| opener.open(s)).await.unwrap();
    assert_eq!(fourth.number, 3);
    assert!(dropped(0), "a's connection was closed");
    assert!(!dropped(1) && !dropped(2));
    assert_eq!(pools.0.lock().open, 3, "never more than the limit");

    // The app whose connection was closed opens one again, at b's cost.
    let again = pools.lease("a", false, |s| opener.open(s)).await.unwrap();
    assert_eq!(again.number, 4);
    assert!(dropped(1) && !dropped(2));
    assert_eq!(pools.0.lock().open, 3);
}

#[tokio::test]
async fn with_every_connection_out_the_next_role_waits_for_one() {
    let (pools, _) = pools(2, 2);
    let opener = Opener::default();
    let first = pools.lease("a", false, |s| opener.open(s)).await.unwrap();
    let second = pools.lease("b", false, |s| opener.open(s)).await.unwrap();
    let mut third = Box::pin(pools.lease("c", false, |s| opener.open(s)));
    assert!(
        waits(&mut third).await,
        "no place, and nothing idle to close"
    );
    assert_eq!(opener.opened(), 2);

    // One comes back: it is closed, and its place goes to the one waiting.
    let closed = Arc::clone(&first.dropped);
    drop(first);
    let third = third.await.unwrap();
    assert_eq!(third.number, 2);
    assert!(closed.load(Ordering::SeqCst));
    assert_eq!(pools.0.lock().open, 2);
    drop((second, third));
}

#[tokio::test]
async fn a_connection_idle_too_long_is_closed_by_the_next_call() {
    let (pools, clock) = pools(2, 8);
    let opener = Opener::default();
    let quiet = pools
        .lease("quiet", false, |s| opener.open(s))
        .await
        .unwrap();
    let closed = Arc::clone(&quiet.dropped);
    drop(quiet);

    // Used again within the minute, it is kept, and its minute starts over.
    clock.store(59, Ordering::SeqCst);
    assert_eq!(
        pools
            .lease("quiet", false, |s| opener.open(s))
            .await
            .unwrap()
            .number,
        0
    );
    clock.store(118, Ordering::SeqCst);
    drop(
        pools
            .lease("busy", false, |s| opener.open(s))
            .await
            .unwrap(),
    );
    assert!(!closed.load(Ordering::SeqCst));
    assert_eq!(pools.0.lock().open, 2);

    // A minute unused: another app's call closes it.
    clock.store(119, Ordering::SeqCst);
    drop(
        pools
            .lease("busy", false, |s| opener.open(s))
            .await
            .unwrap(),
    );
    assert!(closed.load(Ordering::SeqCst));
    assert_eq!(pools.0.lock().open, 1);
    assert_eq!(
        pools
            .lease("quiet", false, |s| opener.open(s))
            .await
            .unwrap()
            .number,
        2
    );
}

#[tokio::test]
async fn an_open_given_up_halfway_gives_its_place_back() {
    let (pools, _) = pools(1, 1);
    let stuck = |slot| async move {
        let _held = slot;
        std::future::pending::<Result<Fake, &str>>().await
    };
    let mut stuck = Box::pin(pools.lease("r", false, stuck));
    assert!(waits(&mut stuck).await);
    assert_eq!(pools.0.lock().open, 1);
    drop(stuck);
    assert_eq!(pools.0.lock().open, 0);
    let opener = Opener::default();
    assert!(pools
        .lease("other", false, |s| opener.open(s))
        .await
        .is_ok());
}

#[tokio::test]
async fn a_connection_closed_to_make_room_keeps_its_place_until_it_has_closed() {
    let (pools, clock) = pools(2, 2);
    let opener = Opener::default();
    *opener.1.lock().unwrap() = Some(Vec::new());
    let a = pools.lease("a", false, |s| opener.open(s)).await.unwrap();
    let b = pools.lease("b", false, |s| opener.open(s)).await.unwrap();
    let closed = Arc::clone(&a.dropped);
    drop(a);
    clock.fetch_add(1, Ordering::SeqCst);
    drop(b);

    // At the limit, a's connection is let go to make room, but it is still
    // closing: the third role waits rather than open a third one.
    let mut third = Box::pin(pools.lease("c", false, |s| opener.open(s)));
    assert!(waits(&mut third).await, "it waits for the close");
    assert!(closed.load(Ordering::SeqCst));
    assert_eq!(opener.opened(), 2);
    assert_eq!(pools.0.lock().open, 2);

    // Once it has closed, its place is taken.
    let slot = opener.1.lock().unwrap().as_mut().unwrap().remove(0);
    drop(slot);
    let third = third.await.unwrap();
    assert_eq!(third.number, 2);
    assert_eq!(pools.0.lock().open, 2);
}

#[tokio::test]
async fn apps_never_take_the_places_kept_for_the_engine() {
    let clock = Arc::new(AtomicU64::new(0));
    let read = Arc::clone(&clock);
    let limits = Limits {
        per_role: 2,
        max_open: 3,
        reserved: 1,
        idle_for: Duration::from_secs(60),
    };
    let pools = Pools::with(
        limits,
        Box::new(move || Duration::from_secs(read.load(Ordering::SeqCst))),
    );
    let opener = Opener::default();
    let a = pools.lease("a", false, |s| opener.open(s)).await.unwrap();
    let b = pools.lease("b", false, |s| opener.open(s)).await.unwrap();
    let mut c = Box::pin(pools.lease("c", false, |s| opener.open(s)));
    assert!(waits(&mut c).await, "the last place is not an app's");

    // The engine's own role is served at once, from the kept place.
    let engine = pools.lease("engine", true, |s| opener.open(s)).await;
    assert_eq!(engine.unwrap().number, 2);
    assert!(waits(&mut c).await);
    // An app's connection back: closed for the app waiting, in its place.
    drop(a);
    assert_eq!(c.await.unwrap().number, 3);
    drop(b);
}
