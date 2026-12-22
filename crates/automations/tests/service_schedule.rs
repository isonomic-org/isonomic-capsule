// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The service's look at the schedules, driven by a clock only the test
//! moves: a fire runs once at its time, a clock set back never fires a
//! time again, fires slept through are caught up or skipped as the
//! automation says, and an automation that is off or paused passes its
//! fires over.

mod support;

use automations::{Cause, Change, Ended, MissedRuns, Status, Trigger};
use support::*;

#[tokio::test]
async fn a_daily_schedule_fires_once_at_its_time_and_keeps_how_it_ended() {
    let h = harness(T0).await;
    let mut changes = h.svc.subscribe();
    let a = h.create(daily_nine()).await;
    assert!(a.enabled);
    assert_eq!(a.checked_until, T0);
    assert_eq!(h.tick_at(T0).await, Some(NINE));
    assert_eq!(h.tick_at(NINE - 1).await, Some(NINE));
    assert!(h.ledger(&a.id).await.is_empty());

    h.fake.hold(true);
    h.fake.script(Ended {
        status: Status::Succeeded,
        reason: None,
        result: Some("Three stories today".into()),
        usage: Some((100, 20)),
    });
    assert_eq!(h.tick_at(NINE).await, Some(NINE + DAY));
    let rows = h.ledger(&a.id).await;
    assert_eq!(rows.len(), 1);
    let queued = &rows[0];
    let n = queued.n;
    assert_eq!(queued.status, Status::Queued);
    assert_eq!(queued.cause, Cause::Schedule);
    assert_eq!(queued.scheduled_for, NINE);
    assert_eq!((queued.started, queued.session.as_deref()), (None, None));

    h.fake.wait_held(n).await;
    let running = h.run(n).await;
    assert_eq!(running.status, Status::Running);
    assert_eq!(running.started, Some(NINE));
    assert_eq!(running.session, Some(session_of(n)));
    assert_eq!(running.ended, None);

    h.clock.set(NINE + 90);
    h.fake.release(n);
    h.settle().await;
    let done = h.run(n).await;
    assert_eq!(done.status, Status::Succeeded);
    assert_eq!(done.session, Some(session_of(n)));
    assert_eq!(done.result.as_deref(), Some("Three stories today"));
    assert_eq!(
        (done.input_tokens, done.output_tokens),
        (Some(100), Some(20))
    );
    assert_eq!((done.started, done.ended), (Some(NINE), Some(NINE + 90)));
    assert_eq!((done.missed, done.reason.as_deref()), (1, None));
    assert_eq!(h.fake.orders().len(), 1);

    let seen: Vec<Change> = std::iter::from_fn(|| changes.try_recv().ok()).collect();
    let told = |status| Change {
        app: APP.into(),
        automation: a.id.clone(),
        run: n,
        status,
    };
    assert_eq!(
        seen,
        [
            told(Status::Queued),
            told(Status::Running),
            told(Status::Succeeded)
        ]
    );
}

#[tokio::test]
async fn a_fire_is_started_once() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.tick_at(NINE).await;
    h.tick_at(NINE).await;
    h.settle().await;
    h.tick_at(NINE).await;
    h.tick_at(NINE + 30).await;
    h.tick_at(NINE + 600).await;
    h.settle().await;
    assert_eq!(statuses(&h.ledger(&a.id).await), [Status::Succeeded]);
    assert_eq!(h.fake.orders().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn looks_at_the_same_time_start_a_fire_once() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.clock.set(NINE + 5);
    let looks: Vec<_> = (0..6)
        .map(|_| {
            let svc = h.svc.clone();
            tokio::spawn(async move { svc.tick().await.unwrap() })
        })
        .collect();
    for look in looks {
        test_support::bound::within("a look", look).await.unwrap();
    }
    h.settle().await;
    assert_eq!(statuses(&h.ledger(&a.id).await), [Status::Succeeded]);
    assert_eq!(h.fake.orders().len(), 1);
}

#[tokio::test]
async fn a_clock_set_back_never_fires_a_time_again() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.tick_at(NINE + 10).await;
    h.settle().await;
    for back in [NINE - HOUR, NINE - 1, NINE, NINE + 5, NINE + 10, NINE + 60] {
        h.tick_at(back).await;
        h.settle().await;
    }
    assert_eq!(h.ledger(&a.id).await.len(), 1);
    assert_eq!(h.fake.orders().len(), 1);
    // Set back a whole day, then forward again: still nothing until the
    // next day's fire.
    h.tick_at(NINE - DAY).await;
    h.tick_at(NINE + DAY - 1).await;
    assert_eq!(h.ledger(&a.id).await.len(), 1);
    h.tick_at(NINE + DAY).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Succeeded, Status::Succeeded]);
    assert_eq!(rows[1].scheduled_for, NINE + DAY);
    assert_eq!(rows[1].cause, Cause::Schedule);
}

#[tokio::test]
async fn sleep_across_fires_catches_up_the_newest_and_skips_the_rest() {
    let h = harness(T0 + 10).await;
    let mut changes = h.svc.subscribe();
    let a = h.create(hourly()).await;
    // Asleep from 00:00:10 to 05:10: 01:00 to 05:00 passed.
    h.tick_at(T0 + 5 * HOUR + 600).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Skipped, Status::Succeeded]);
    let (skipped, ran) = (&rows[0], &rows[1]);
    assert_eq!(skipped.scheduled_for, T0 + 4 * HOUR);
    assert_eq!(skipped.missed, 4);
    assert_eq!(skipped.reason.as_deref(), Some("missed"));
    assert_eq!(skipped.session, None);
    assert_eq!(ran.cause, Cause::CatchUp);
    assert_eq!(ran.scheduled_for, T0 + 5 * HOUR);
    assert_eq!(ran.missed, 1);
    assert_eq!(h.fake.orders().len(), 1);
    let first = changes.try_recv().unwrap();
    assert_eq!((first.run, first.status), (skipped.n, Status::Skipped));

    // The next on-time fire runs as scheduled.
    h.tick_at(T0 + 6 * HOUR + 3).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2].cause, Cause::Schedule);
}

#[tokio::test]
async fn with_no_missed_runs_a_sleep_only_skips() {
    let h = harness(T0 + 10).await;
    let mut s = spec(hourly());
    s.missed = MissedRuns::None;
    let a = h.create_spec(s).await;
    h.tick_at(T0 + 5 * HOUR + 600).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Skipped]);
    assert_eq!(rows[0].scheduled_for, T0 + 5 * HOUR);
    assert_eq!(rows[0].missed, 5);
    assert_eq!(rows[0].reason.as_deref(), Some("missed"));
    assert!(h.fake.orders().is_empty());

    h.tick_at(T0 + 6 * HOUR + 3).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Skipped, Status::Succeeded]);
    assert_eq!(rows[1].cause, Cause::Schedule);
}

#[tokio::test]
async fn a_one_time_trigger_fires_once_then_turns_itself_off() {
    let h = harness(T0).await;
    let a = h.create(Trigger::Once { at: T0 + 600 }).await;
    assert_eq!(h.tick_at(T0 + 599).await, Some(T0 + 600));
    h.tick_at(T0 + 600).await;
    assert!(!h.svc.get(APP, &a.id).await.unwrap().enabled);
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Succeeded]);
    assert_eq!(rows[0].scheduled_for, T0 + 600);
    h.tick_at(T0 + 700).await;
    // Turned on again, its time has passed.
    h.svc.set_enabled(APP, &a.id, true).await.unwrap();
    h.tick_at(T0 + 800).await;
    h.tick_at(T0 + DAY).await;
    h.settle().await;
    assert_eq!(h.ledger(&a.id).await.len(), 1);
    assert_eq!(h.fake.orders().len(), 1);
}

#[tokio::test]
async fn a_one_time_trigger_slept_through_catches_up_once() {
    let h = harness(T0).await;
    let a = h.create(Trigger::Once { at: T0 + 600 }).await;
    h.tick_at(T0 + 3 * HOUR).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Succeeded]);
    assert_eq!(rows[0].cause, Cause::CatchUp);
    assert!(!h.svc.get(APP, &a.id).await.unwrap().enabled);
}

#[tokio::test]
async fn an_automation_turned_off_does_not_fire_nor_catch_up_when_turned_on() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.svc.set_enabled(APP, &a.id, false).await.unwrap();
    assert!(!h.svc.get(APP, &a.id).await.unwrap().enabled);
    assert_eq!(h.tick_at(NINE).await, None);
    h.tick_at(NINE + 3 * HOUR).await;
    h.svc.set_enabled(APP, &a.id, true).await.unwrap();
    h.tick_at(NINE + 3 * HOUR + 1).await;
    h.tick_at(NINE + 4 * HOUR).await;
    h.settle().await;
    assert!(h.ledger(&a.id).await.is_empty());
    h.tick_at(NINE + DAY).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Succeeded]);
    assert_eq!(rows[0].scheduled_for, NINE + DAY);
    assert_eq!(rows[0].cause, Cause::Schedule);
}

#[tokio::test]
async fn a_pause_ended_early_does_not_catch_up_what_it_passed_over() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.svc
        .pause_until(APP, &a.id, Some(NINE + 2 * DAY))
        .await
        .unwrap();
    assert_eq!(h.tick_at(NINE).await, Some(NINE + 2 * DAY));
    h.tick_at(NINE + 3 * HOUR).await;
    h.svc.pause_until(APP, &a.id, None).await.unwrap();
    assert_eq!(h.svc.get(APP, &a.id).await.unwrap().paused_until, None);
    h.tick_at(NINE + 3 * HOUR + 1).await;
    h.settle().await;
    assert!(h.ledger(&a.id).await.is_empty());
    h.tick_at(NINE + DAY).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Succeeded]);
    assert_eq!(rows[0].scheduled_for, NINE + DAY);
    assert_eq!(rows[0].cause, Cause::Schedule);
}

#[tokio::test]
async fn a_pause_that_ends_at_its_time_lets_later_fires_run() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.svc
        .pause_until(APP, &a.id, Some(NINE + HOUR))
        .await
        .unwrap();
    h.tick_at(NINE).await;
    h.tick_at(NINE + HOUR).await;
    h.tick_at(NINE + 2 * HOUR).await;
    h.settle().await;
    assert!(h.ledger(&a.id).await.is_empty());
    // Asleep past the next day's fire: it is caught up, and the fire the
    // pause passed over is not counted as missed.
    h.tick_at(NINE + DAY + 3 * HOUR).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Succeeded]);
    assert_eq!(rows[0].scheduled_for, NINE + DAY);
    assert_eq!(rows[0].cause, Cause::CatchUp);
}

#[tokio::test]
async fn a_fire_at_the_very_end_of_a_pause_runs() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.svc.pause_until(APP, &a.id, Some(NINE)).await.unwrap();
    // Fires before the pause's end are passed over; this one is not
    // before it, and the preview says it comes.
    assert_eq!(h.svc.next_fires(APP, &a.id, 1).await.unwrap(), [NINE]);
    h.tick_at(NINE).await;
    h.tick_at(NINE + 30).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Succeeded]);
    assert_eq!(rows[0].scheduled_for, NINE);
}

#[tokio::test]
async fn the_look_says_when_the_next_fire_is() {
    let h = harness(T0).await;
    assert_eq!(h.tick_at(T0).await, None);
    let a = h.create(daily_nine()).await;
    let b = h.create(hourly()).await;
    assert_eq!(h.tick_at(T0 + 10).await, Some(T0 + HOUR));
    h.svc.set_enabled(APP, &b.id, false).await.unwrap();
    assert_eq!(h.tick_at(T0 + 20).await, Some(NINE));
    h.svc
        .pause_until(APP, &a.id, Some(T0 + 2 * HOUR))
        .await
        .unwrap();
    assert_eq!(h.tick_at(T0 + 30).await, Some(T0 + 2 * HOUR));
    h.create(Trigger::Manual).await;
    assert_eq!(h.tick_at(T0 + 40).await, Some(T0 + 2 * HOUR));
}
