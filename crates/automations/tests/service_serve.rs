// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The service's loop and what a look does in the cases a single fire
//! does not show: how long the loop waits, that a change wakes it at
//! once, that its first look waits for the engine's start, a one-time
//! automation whose time went by unlooked at, and one automation's failed
//! write not keeping the others from being looked at.

mod support;

use std::time::Duration;

use automations::{wait_for, Limits, Status, Trigger, MAX_WAIT};
use support::*;
use test_support::bound;
use tokio::sync::oneshot;

/// Limits under which only a change, or the first look, makes the loop
/// look: its longest wait is longer than any test's bound.
fn only_on_change() -> Limits {
    Limits {
        most_between_looks: Duration::from_secs(24 * 3600),
        ..Limits::default()
    }
}

/// Wait until `id`'s ledger has `count` rows.
async fn rows(h: &Harness, id: &str, count: usize) {
    bound::within(&format!("{count} rows for {id}"), async {
        while h.ledger(id).await.len() < count {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

#[test]
fn the_loop_waits_until_the_next_fire_and_never_longer_than_its_most() {
    let most = MAX_WAIT;
    assert_eq!(
        wait_for(Some(NINE), NINE - 10, most),
        Duration::from_secs(10)
    );
    assert_eq!(
        wait_for(Some(NINE), NINE - 3600, most),
        Duration::from_secs(30)
    );
    // A fire due now, or already past, is looked at again a second on.
    assert_eq!(wait_for(Some(NINE), NINE, most), Duration::from_secs(1));
    assert_eq!(
        wait_for(Some(NINE), NINE + 50, most),
        Duration::from_secs(1)
    );
    assert_eq!(wait_for(None, NINE, most), most);
    assert_eq!(MAX_WAIT, Duration::from_secs(30));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_wakes_the_loop_at_once() {
    let h = harness_with(NINE - 100, only_on_change()).await;
    let a = h.create(daily_nine()).await;
    h.clock.set(NINE);
    // The service opened again over the same registry: the create above
    // left the first one a wake-up the loop would take for a change.
    let svc = open(h.store.clone(), &h.clock, &h.fake, only_on_change()).await;
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn({
        let svc = svc.clone();
        async move {
            svc.serve(async {
                let _ = stopped.await;
            })
            .await
        }
    });
    // The first look runs today's fire; the loop then waits a day.
    rows(&h, &a.id, 1).await;
    settle(&svc).await;

    // Tomorrow's fire is due, but only a change makes the loop look.
    h.clock.set(NINE + DAY);
    svc.create(APP, spec(Trigger::Manual)).await.unwrap();
    rows(&h, &a.id, 2).await;
    let ledger = h.ledger(&a.id).await;
    assert_eq!(ledger[1].scheduled_for, NINE + DAY);
    settle(&svc).await;

    stop.send(()).unwrap();
    bound::within("the loop to stop", serving).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_look_waits_until_the_start_has_settled() {
    let h = harness_with(NINE - 100, only_on_change()).await;
    let a = h.create(daily_nine()).await;
    h.clock.set(NINE);
    let (started, settled) = oneshot::channel::<()>();
    let (stop, stopped) = oneshot::channel::<()>();
    let svc = h.svc.clone();
    let serving = tokio::spawn(async move {
        let ready = async {
            let _ = settled.await;
        };
        svc.serve_after(ready, async {
            let _ = stopped.await;
        })
        .await
    });
    // A change while the start goes on does not make it look.
    h.svc.create(APP, spec(Trigger::Manual)).await.unwrap();
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert!(
        h.ledger(&a.id).await.is_empty(),
        "it looked before the start"
    );

    started.send(()).unwrap();
    rows(&h, &a.id, 1).await;
    h.settle().await;
    stop.send(()).unwrap();
    bound::within("the loop to stop", serving).await.unwrap();
}

#[tokio::test]
async fn the_loop_stops_before_its_first_look_too() {
    let h = harness(NINE).await;
    let (stop, stopped) = oneshot::channel::<()>();
    let svc = h.svc.clone();
    let serving = tokio::spawn(async move {
        svc.serve_after(std::future::pending(), async {
            let _ = stopped.await;
        })
        .await
    });
    stop.send(()).unwrap();
    bound::within("the loop to stop", serving).await.unwrap();
}

#[tokio::test]
async fn a_one_time_automation_whose_time_passed_in_a_pause_is_missed_and_off() {
    let h = harness(T0).await;
    let a = h.create(Trigger::Once { at: NINE }).await;
    h.svc
        .pause_until(APP, &a.id, Some(NINE + HOUR))
        .await
        .unwrap();
    h.tick_at(NINE).await;
    assert!(h.ledger(&a.id).await.is_empty());
    h.tick_at(NINE + 2 * HOUR).await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Skipped]);
    assert_eq!(rows[0].scheduled_for, NINE);
    assert_eq!(rows[0].reason.as_deref(), Some("missed"));
    assert!(!h.svc.get(APP, &a.id).await.unwrap().enabled);
}

#[tokio::test]
async fn a_one_time_automation_older_than_a_look_reaches_back_is_missed_and_off() {
    let h = harness(T0).await;
    let a = h.create(Trigger::Once { at: NINE }).await;
    h.tick_at(NINE + 8 * DAY).await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Skipped]);
    assert_eq!(rows[0].scheduled_for, NINE);
    assert!(!h.svc.get(APP, &a.id).await.unwrap().enabled);
    // Looked at again, nothing more is recorded.
    h.tick_at(NINE + 9 * DAY).await;
    assert_eq!(h.ledger(&a.id).await.len(), 1);
}

#[tokio::test]
async fn one_automations_failed_write_does_not_keep_the_others_from_their_look() {
    // A look takes automations oldest first, so the refused one comes
    // before the other.
    let h = harness(T0).await;
    let first = h.create(daily_nine()).await;
    let second = h.create(daily_nine()).await;
    let refused = first.id.clone();
    h.store
        .write_blocking(move |c| {
            c.execute_batch(&format!(
                "CREATE TRIGGER refuse BEFORE INSERT ON automation_runs
                 WHEN NEW.automation = '{refused}'
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;"
            ))
        })
        .unwrap();
    assert_eq!(h.tick_at(NINE).await, Some(NINE + DAY));
    assert!(h.ledger(&first.id).await.is_empty());
    assert_eq!(h.ledger(&second.id).await.len(), 1);
    h.settle().await;
}
