// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The calls an app makes: what a description must hold to be taken, what
//! one app may reach, removing an automation and its ledger, the preview
//! of its next fires, "Run now" and cancelling a run.

mod support;

use automations::{Cause, Error, Limits, Status, Trigger};
use support::*;

fn invalid(result: Result<automations::Automation, Error>) -> String {
    match result {
        Err(Error::Invalid(why)) => why,
        other => panic!("not refused as invalid: {other:?}"),
    }
}

#[tokio::test]
async fn create_refuses_what_cannot_run() {
    let h = harness(T0).await;
    let bad_cron = invalid(h.svc.create(APP, spec(cron("61 * * * *", "UTC"))).await);
    assert!(bad_cron.contains("minute"), "{bad_cron}");
    let bad_zone = invalid(
        h.svc
            .create(APP, spec(cron("0 9 * * *", "Atlantis/Capital")))
            .await,
    );
    assert!(bad_zone.contains("Atlantis/Capital"), "{bad_zone}");
    let short = Trigger::Interval {
        every_secs: 59,
        from: T0,
    };
    let why = invalid(h.svc.create(APP, spec(short)).await);
    assert!(why.contains("59 seconds"), "{why}");
    let mut blank = spec(daily_nine());
    blank.step.instructions = " \n\t ".into();
    let why = invalid(h.svc.create(APP, blank).await);
    assert!(why.contains("instructions"), "{why}");
    let mut nameless = spec(daily_nine());
    nameless.name = "  ".into();
    assert!(invalid(h.svc.create(APP, nameless).await).contains("name"));
    let mut no_preset = spec(daily_nine());
    no_preset.step.preset = String::new();
    assert!(invalid(h.svc.create(APP, no_preset).await).contains("preset"));
    let mut too_quick = spec(daily_nine());
    too_quick.step.wall_clock_secs = 9;
    assert!(invalid(h.svc.create(APP, too_quick).await).contains("time limit"));
    // A schedule that never fires again.
    for trigger in [
        Trigger::Once { at: T0 },
        Trigger::Once { at: T0 - 1 },
        cron("0 0 30 2 *", "UTC"),
    ] {
        let why = invalid(h.svc.create(APP, spec(trigger.clone())).await);
        assert_eq!(why, "the schedule never fires again", "{trigger:?}");
    }
    assert!(h.svc.list(APP).await.unwrap().is_empty());

    // The shortest interval, a time just ahead and only "Run now" are taken.
    let shortest = Trigger::Interval {
        every_secs: 60,
        from: T0,
    };
    h.svc.create(APP, spec(shortest)).await.unwrap();
    h.svc
        .create(APP, spec(Trigger::Once { at: T0 + 1 }))
        .await
        .unwrap();
    h.svc.create(APP, spec(Trigger::Manual)).await.unwrap();
    assert_eq!(h.svc.list(APP).await.unwrap().len(), 3);
}

#[tokio::test]
async fn update_refuses_what_cannot_run_and_keeps_the_old() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    let refused = h.svc.update(APP, &a.id, spec(cron("0 25 * * *", "UTC")));
    assert!(matches!(refused.await, Err(Error::Invalid(_))));
    assert_eq!(h.svc.get(APP, &a.id).await.unwrap().spec, a.spec);
    let mut changed = spec(hourly());
    changed.name = "Hourly".into();
    let updated = h.svc.update(APP, &a.id, changed.clone()).await.unwrap();
    assert_eq!(updated.spec, changed);
    assert_eq!(h.svc.get(APP, &a.id).await.unwrap().spec, changed);
}

#[tokio::test]
async fn an_app_reaches_only_its_own_automations() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    let n = h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    let other = h.svc.create(OTHER_APP, spec(hourly())).await.unwrap();

    let s = &h.svc;
    assert_eq!(s.get(OTHER_APP, &a.id).await, Err(Error::NotFound));
    let theirs = s.list(OTHER_APP).await.unwrap();
    assert_eq!(
        theirs.iter().map(|x| &x.id).collect::<Vec<_>>(),
        [&other.id]
    );
    let ours = s.list(APP).await.unwrap();
    assert_eq!(ours.iter().map(|x| &x.id).collect::<Vec<_>>(), [&a.id]);
    assert_eq!(s.run_now(OTHER_APP, &a.id).await, Err(Error::NotFound));
    assert_eq!(s.runs(OTHER_APP, &a.id, 10).await, Err(Error::NotFound));
    assert_eq!(s.run(OTHER_APP, n).await, Err(Error::NotFound));
    assert_eq!(s.cancel(OTHER_APP, n).await, Err(Error::NotFound));
    assert_eq!(
        s.next_fires(OTHER_APP, &a.id, 3).await,
        Err(Error::NotFound)
    );
    let update = s.update(OTHER_APP, &a.id, spec(hourly())).await;
    assert_eq!(update, Err(Error::NotFound));
    let enable = s.set_enabled(OTHER_APP, &a.id, false).await;
    assert_eq!(enable, Err(Error::NotFound));
    let pause = s.pause_until(OTHER_APP, &a.id, Some(T0 + DAY)).await;
    assert_eq!(pause, Err(Error::NotFound));
    assert_eq!(s.remove(OTHER_APP, &a.id).await, Err(Error::NotFound));

    // Nothing of it changed.
    let still = s.get(APP, &a.id).await.unwrap();
    assert_eq!(still, a);
    assert_eq!(h.ledger(&a.id).await.len(), 1);
    // And an id nobody has.
    assert_eq!(s.get(APP, "aut_nothing").await, Err(Error::NotFound));
    assert_eq!(s.remove(APP, "aut_nothing").await, Err(Error::NotFound));
    assert_eq!(s.run(APP, 9_999).await, Err(Error::NotFound));
}

#[tokio::test]
async fn remove_deletes_the_automation_and_its_ledger_and_stops_its_run() {
    let h = harness(T0).await;
    let a = h.create(Trigger::Manual).await;
    let keep = h.create(Trigger::Manual).await;
    let first = h.svc.run_now(APP, &a.id).await.unwrap();
    let kept = h.svc.run_now(APP, &keep.id).await.unwrap();
    h.settle().await;
    h.fake.hold(true);
    let held = h.svc.run_now(APP, &a.id).await.unwrap();
    h.fake.wait_held(held).await;
    assert_eq!(h.rows_in_store().await, 3);

    h.svc.remove(APP, &a.id).await.unwrap();
    h.settle().await;
    assert!(h.fake.held().is_empty(), "the run was stopped");
    assert_eq!(h.svc.get(APP, &a.id).await, Err(Error::NotFound));
    assert_eq!(h.svc.run(APP, first).await, Err(Error::NotFound));
    assert_eq!(h.svc.run(APP, held).await, Err(Error::NotFound));
    assert_eq!(h.svc.runs(APP, &a.id, 10).await, Err(Error::NotFound));
    assert_eq!(h.rows_in_store().await, 1);
    assert_eq!(h.run(kept).await.status, Status::Succeeded);
    assert_eq!(h.svc.remove(APP, &a.id).await, Err(Error::NotFound));
}

#[tokio::test]
async fn next_fires_gives_the_next_times() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    let next = h.svc.next_fires(APP, &a.id, 3).await.unwrap();
    assert_eq!(next, [NINE, NINE + DAY, NINE + 2 * DAY]);
    assert!(h.svc.next_fires(APP, &a.id, 0).await.unwrap().is_empty());
    // At most a preview's worth.
    let many = h.svc.next_fires(APP, &a.id, 1000).await.unwrap();
    assert_eq!(many.len(), 20);
    assert_eq!(many[19], NINE + 19 * DAY);
    // Strictly after now.
    h.clock.set(NINE);
    let next = h.svc.next_fires(APP, &a.id, 1).await.unwrap();
    assert_eq!(next, [NINE + DAY]);
    // A pause moves the first past its end.
    h.clock.set(T0);
    h.svc.pause_until(APP, &a.id, Some(NINE + 1)).await.unwrap();
    let next = h.svc.next_fires(APP, &a.id, 2).await.unwrap();
    assert_eq!(next, [NINE + DAY, NINE + 2 * DAY]);

    let once = h.create(Trigger::Once { at: T0 + 600 }).await;
    let next = h.svc.next_fires(APP, &once.id, 5).await.unwrap();
    assert_eq!(next, [T0 + 600]);
    let every = Trigger::Interval {
        every_secs: 900,
        from: T0 - 100,
    };
    let every = h.create(every).await;
    let next = h.svc.next_fires(APP, &every.id, 3).await.unwrap();
    assert_eq!(next, [T0 + 800, T0 + 1700, T0 + 2600]);
    let manual = h.create(Trigger::Manual).await;
    assert!(h
        .svc
        .next_fires(APP, &manual.id, 3)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn run_now_works_while_off_and_leaves_the_schedule_alone() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.svc.set_enabled(APP, &a.id, false).await.unwrap();
    let before = h.svc.get(APP, &a.id).await.unwrap();
    h.fake.hold(true);
    h.clock.set(T0 + 100);
    let n = h.svc.run_now(APP, &a.id).await.unwrap();
    h.fake.wait_held(n).await;
    assert_eq!(h.svc.run_now(APP, &a.id).await, Err(Error::AlreadyRunning));
    h.fake.release(n);
    h.settle().await;
    let run = h.run(n).await;
    assert_eq!(run.status, Status::Succeeded);
    assert_eq!(run.cause, Cause::Manual);
    assert_eq!(run.scheduled_for, T0 + 100);
    let after = h.svc.get(APP, &a.id).await.unwrap();
    assert_eq!(after.checked_until, before.checked_until);
    assert!(!after.enabled);
    // Still off: its schedule does not fire.
    h.fake.hold(false);
    h.tick_at(NINE).await;
    h.settle().await;
    assert_eq!(h.ledger(&a.id).await.len(), 1);
}

#[tokio::test]
async fn run_now_does_not_take_the_place_of_the_next_fire() {
    let h = harness(T0).await;
    let a = h.create(daily_nine()).await;
    h.clock.set(NINE - 600);
    let first = h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    // Twice in the same second: each is a run of its own.
    let second = h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    assert_ne!(first, second);
    assert_eq!(h.svc.get(APP, &a.id).await.unwrap().checked_until, T0);
    h.tick_at(NINE).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    let causes: Vec<Cause> = rows.iter().map(|r| r.cause).collect();
    assert_eq!(causes, [Cause::Manual, Cause::Manual, Cause::Schedule]);
    assert_eq!(statuses(&rows), [Status::Succeeded; 3]);
    assert_eq!(rows[2].scheduled_for, NINE);
}

#[tokio::test]
async fn a_cancelled_run_ends_cancelled() {
    let h = harness(T0).await;
    let a = h.create(Trigger::Manual).await;
    h.fake.hold(true);
    let n = h.svc.run_now(APP, &a.id).await.unwrap();
    h.fake.wait_held(n).await;
    assert_eq!(h.svc.cancel(OTHER_APP, n).await, Err(Error::NotFound));
    assert!(h.fake.is_held(n));
    h.clock.set(T0 + 42);
    h.svc.cancel(APP, n).await.unwrap();
    h.settle().await;
    let run = h.run(n).await;
    assert_eq!(run.status, Status::Cancelled);
    assert_eq!(run.ended, Some(T0 + 42));
    assert_eq!(run.session, Some(session_of(n)));
    // Over now: there is nothing to cancel.
    assert_eq!(h.svc.cancel(APP, n).await, Err(Error::NotFound));
    // And it can run again.
    h.fake.hold(false);
    h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
}

#[tokio::test]
async fn a_cancelled_run_still_waiting_for_a_slot_never_starts() {
    let h = harness_with(
        T0,
        Limits {
            concurrent_runs: 1,
            ..Limits::default()
        },
    )
    .await;
    let a = h.create(Trigger::Manual).await;
    let b = h.create(Trigger::Manual).await;
    h.fake.hold(true);
    let first = h.svc.run_now(APP, &a.id).await.unwrap();
    h.fake.wait_held(first).await;
    let waiting = h.svc.run_now(APP, &b.id).await.unwrap();
    tokio::task::yield_now().await;
    assert_eq!(h.run(waiting).await.status, Status::Queued);
    h.svc.cancel(APP, waiting).await.unwrap();
    test_support::bound::until("the queued run to end", || {
        h.store
            .read_blocking(move |c| {
                c.query_row(
                    "SELECT status FROM automation_runs WHERE n = ?1",
                    [waiting],
                    |r| r.get::<_, String>(0),
                )
            })
            .unwrap()
            == "cancelled"
    })
    .await;
    let run = h.run(waiting).await;
    assert_eq!(run.status, Status::Cancelled);
    assert_eq!(run.started, None);
    assert_eq!(run.session, None);
    h.fake.release(first);
    h.settle().await;
    assert_eq!(h.fake.orders().len(), 1);
}
