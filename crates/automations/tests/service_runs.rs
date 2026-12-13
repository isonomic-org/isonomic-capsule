// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The runs the service starts: never two of one automation, at most a
//! few at once, never started again after the engine stopped, written
//! before they are told, handed this run's inputs, and stopped at
//! shutdown.

mod support;

use std::sync::Arc;

use automations::{Change, Ended, Error, Limits, Status, Trigger};
use capsule_core::ManualClock;
use support::*;
use test_support::bound;
use tokio::sync::broadcast;

#[tokio::test]
async fn a_fire_while_the_last_run_is_going_is_skipped_as_overlap() {
    let h = harness(T0 + 10).await;
    let a = h.create(hourly()).await;
    h.fake.hold(true);
    h.tick_at(T0 + HOUR).await;
    let first = h.ledger(&a.id).await[0].n;
    h.fake.wait_held(first).await;
    h.tick_at(T0 + 2 * HOUR).await;
    assert_eq!(h.svc.run_now(APP, &a.id).await, Err(Error::AlreadyRunning));
    let rows = h.ledger(&a.id).await;
    assert_eq!(statuses(&rows), [Status::Running, Status::Skipped]);
    assert_eq!(rows[1].scheduled_for, T0 + 2 * HOUR);
    assert_eq!(rows[1].reason.as_deref(), Some("overlap"));
    assert_eq!(rows[1].session, None);
    h.fake.release(first);
    h.settle().await;
    assert_eq!(h.fake.orders().len(), 1);

    // The run over, the next fire runs.
    h.fake.hold(false);
    h.tick_at(T0 + 3 * HOUR).await;
    h.settle().await;
    let rows = h.ledger(&a.id).await;
    assert_eq!(
        statuses(&rows),
        [Status::Succeeded, Status::Skipped, Status::Succeeded]
    );
}

#[tokio::test]
async fn the_global_limit_keeps_a_second_run_queued_until_the_first_ends() {
    let h = harness_with(
        T0,
        Limits {
            concurrent_runs: 1,
            ..Limits::default()
        },
    )
    .await;
    let a = h.create(daily_nine()).await;
    let b = h.create(daily_nine()).await;
    h.fake.hold(true);
    h.tick_at(NINE).await;
    let na = h.ledger(&a.id).await[0].n;
    let nb = h.ledger(&b.id).await[0].n;
    let first = h.fake.wait_held_count(1).await[0];
    let second = if first == na { nb } else { na };
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(h.fake.held(), [first]);
    assert_eq!(h.fake.orders().len(), 1);
    assert_eq!(h.run(first).await.status, Status::Running);
    assert_eq!(h.run(second).await.status, Status::Queued);

    h.clock.set(NINE + 60);
    h.fake.release(first);
    h.fake.wait_held(second).await;
    assert_eq!(h.run(first).await.status, Status::Succeeded);
    let running = h.run(second).await;
    assert_eq!(running.status, Status::Running);
    assert_eq!(running.started, Some(NINE + 60));
    assert_eq!(running.scheduled_for, NINE);
    h.fake.release(second);
    h.settle().await;
    assert_eq!(h.run(second).await.status, Status::Succeeded);
    assert_eq!(h.fake.orders().len(), 2);
}

#[tokio::test]
async fn runs_cut_off_by_a_stop_are_interrupted_and_never_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let clock = Arc::new(ManualClock::at(T0));
    let fake = Fake::new();
    let limits = Limits {
        concurrent_runs: 1,
        ..Limits::default()
    };
    let first = open(registry::Store::open(&path).unwrap(), &clock, &fake, limits).await;
    let a = first.create(APP, spec(daily_nine())).await.unwrap();
    let b = first.create(APP, spec(daily_nine())).await.unwrap();
    fake.hold(true);
    clock.set(NINE);
    first.tick().await.unwrap();
    let held = fake.wait_held_count(1).await[0];

    // The engine stops without a word: the first service is neither
    // settled nor shut down when the next one opens the same file.
    clock.set(NINE + 300);
    let second = open(registry::Store::open(&path).unwrap(), &clock, &fake, limits).await;
    let mut rows = second.runs(APP, &a.id, 10).await.unwrap();
    rows.extend(second.runs(APP, &b.id, 10).await.unwrap());
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(row.status, Status::Interrupted, "{row:?}");
        assert_eq!(row.ended, Some(NINE + 300));
        assert_eq!(
            row.reason.as_deref(),
            Some("the engine stopped during the run")
        );
    }
    let held_row = rows.iter().find(|r| r.n == held).unwrap();
    assert_eq!(held_row.session, Some(session_of(held)));

    // The next look does not start them again.
    clock.set(NINE + 360);
    second.tick().await.unwrap();
    settle(&second).await;
    assert_eq!(fake.orders().len(), 1);

    // Nor does the old one's queued run, given the slot, and the cut-off
    // run's late end does not overwrite what the new engine wrote.
    fake.release(held);
    settle(&first).await;
    assert_eq!(fake.orders().len(), 1);
    for id in [&a.id, &b.id] {
        let rows = second.runs(APP, id, 10).await.unwrap();
        assert_eq!(statuses(&rows), [Status::Interrupted]);
    }
}

/// The status a change says, as the registry has it when it is told.
async fn check_written(h: &Harness, change: &Change) {
    assert_eq!(change.app, APP);
    let run = h.svc.run(&change.app, change.run).await.unwrap();
    assert_eq!(run.automation, change.automation);
    assert_eq!(run.status, change.status, "{change:?}");
}

async fn next_change(changes: &mut broadcast::Receiver<Change>) -> Change {
    bound::within("a change", changes.recv()).await.unwrap()
}

#[tokio::test]
async fn every_change_is_written_before_it_is_told() {
    let h = harness_with(
        T0,
        Limits {
            concurrent_runs: 1,
            ..Limits::default()
        },
    )
    .await;
    let mut changes = h.svc.subscribe();
    let a = h.create(daily_nine()).await;
    let b = h.create(daily_nine()).await;
    h.fake.hold(true);
    h.tick_at(NINE).await;
    let queued: Vec<Change> = std::iter::from_fn(|| changes.try_recv().ok()).collect();
    assert_eq!(queued.len(), 2);
    for change in &queued {
        assert_eq!(change.status, Status::Queued);
        check_written(&h, change).await;
    }
    let mut ids: Vec<&String> = queued.iter().map(|c| &c.automation).collect();
    ids.sort();
    let mut want = vec![&a.id, &b.id];
    want.sort();
    assert_eq!(ids, want);

    let running = next_change(&mut changes).await;
    assert_eq!(running.status, Status::Running);
    check_written(&h, &running).await;
    let first = running.run;
    h.fake.wait_held(first).await;
    let other = queued.iter().find(|c| c.run != first).unwrap().run;

    h.svc.cancel(APP, other).await.unwrap();
    let cancelled = next_change(&mut changes).await;
    assert_eq!(
        (cancelled.run, cancelled.status),
        (other, Status::Cancelled)
    );
    check_written(&h, &cancelled).await;

    h.fake.release(first);
    let done = next_change(&mut changes).await;
    assert_eq!((done.run, done.status), (first, Status::Succeeded));
    check_written(&h, &done).await;
    h.settle().await;

    // A skipped fire is told once it is written, too.
    let c = h.create(hourly()).await;
    h.fake.hold(false);
    h.tick_at(NINE + 3 * HOUR + 600).await;
    let skipped = changes.try_recv().unwrap();
    assert_eq!(skipped.status, Status::Skipped);
    assert_eq!(skipped.automation, c.id);
    check_written(&h, &skipped).await;
    h.settle().await;
}

fn rank(status: Status) -> u8 {
    match status {
        Status::Queued => 0,
        Status::Running => 1,
        _ => 2,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subscriber_on_another_thread_never_reads_an_older_status() {
    let h = harness(T0 + 10).await;
    let manual = h.create(Trigger::Manual).await;
    let mut late = spec(hourly());
    late.missed = automations::MissedRuns::None;
    let skipping = h.create_spec(late).await;
    let mut changes = h.svc.subscribe();
    let svc = h.svc.clone();
    // Four runs of three changes each, and one skipped fire.
    let expected = 4 * 3 + 1;
    let watcher = tokio::spawn(async move {
        let mut seen = Vec::new();
        while seen.len() < expected {
            let change = changes.recv().await.unwrap();
            let run = svc.run(&change.app, change.run).await.unwrap();
            seen.push((change.status, run.status));
        }
        seen
    });
    for _ in 0..4 {
        h.svc.run_now(APP, &manual.id).await.unwrap();
        h.settle().await;
    }
    h.tick_at(T0 + 3 * HOUR + 600).await;
    h.settle().await;
    let seen = bound::within("the watcher", watcher).await.unwrap();
    for (told, written) in &seen {
        assert!(
            rank(*written) >= rank(*told),
            "told {told:?}, read {written:?}"
        );
        if rank(*told) == 2 {
            assert_eq!(written, told);
        }
    }
    assert_eq!(h.ledger(&skipping.id).await.len(), 1);
}

#[tokio::test]
async fn the_order_gets_this_runs_times_and_cause() {
    let h = harness(T0).await;
    let mut s = spec(cron("0 9 * * *", "America/New_York"));
    s.name = "Morning in New York".into();
    s.step.model = Some("small".into());
    s.step.instructions =
        "for {{scheduled_for}} at {{started_at}} as {{cause}}; {{other}} stays".into();
    let a = h.create_spec(s).await;
    // 09:00 EST is 2026-12-14T14:00:00Z; the look comes 30 s later.
    let fire = 1_797_256_800;
    h.tick_at(fire + 30).await;
    h.settle().await;
    // Asleep through the next day's fire, awake at 12:00 EST
    // (2026-12-15T17:00:00Z).
    h.tick_at(fire + DAY + 3 * HOUR).await;
    h.settle().await;
    h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    // An interval has no zone: its times are in UTC.
    let every = Trigger::Interval {
        every_secs: 3600,
        from: T0,
    };
    let b = h.create(every).await;
    h.svc.run_now(APP, &b.id).await.unwrap();
    h.settle().await;

    let orders = h.fake.orders();
    let texts: Vec<&str> = orders
        .iter()
        .map(|j| j.step.instructions.as_str())
        .collect();
    assert_eq!(
        texts,
        [
            "for 2026-12-14T09:00:00-05:00 at 2026-12-14T09:00:30-05:00 as schedule; \
             {{other}} stays",
            "for 2026-12-15T09:00:00-05:00 at 2026-12-15T12:00:00-05:00 as catch_up; \
             {{other}} stays",
            "for 2026-12-15T12:00:00-05:00 at 2026-12-15T12:00:00-05:00 as manual; \
             {{other}} stays",
            "Summarise the news",
        ]
    );
    let order = &orders[0];
    assert_eq!(order.automation, a.id);
    assert_eq!(order.app, APP);
    assert_eq!(order.name, "Morning in New York");
    assert_eq!(order.step.preset, "chat");
    assert_eq!(order.step.model.as_deref(), Some("small"));
    assert_eq!(order.step.wall_clock_secs, 600);
    let rows = h.ledger(&a.id).await;
    assert_eq!(order.run, rows[0].n);
    // The stored description keeps its placeholders.
    let stored = h.svc.get(APP, &a.id).await.unwrap();
    assert!(stored
        .spec
        .step
        .instructions
        .starts_with("for {{scheduled_for}}"));
}

#[tokio::test]
async fn an_interval_run_now_says_its_times_in_utc() {
    let h = harness(NINE).await;
    let mut s = spec(Trigger::Interval {
        every_secs: 3600,
        from: T0,
    });
    s.step.instructions = "{{scheduled_for}} {{started_at}} {{cause}}".into();
    let a = h.create_spec(s).await;
    h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    assert_eq!(
        h.fake.orders()[0].step.instructions,
        "2026-12-14T09:00:00+00:00 2026-12-14T09:00:00+00:00 manual"
    );
}

#[tokio::test]
async fn shutdown_stops_every_run_in_hand() {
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
    let c = h.create(hourly()).await;
    h.fake.hold(true);
    let running = h.svc.run_now(APP, &a.id).await.unwrap();
    h.fake.wait_held(running).await;
    let queued = h.svc.run_now(APP, &b.id).await.unwrap();
    h.clock.set(T0 + 50);
    bound::within("the shutdown", h.svc.shutdown()).await;
    assert!(h.fake.held().is_empty());
    let r = h.run(running).await;
    assert_eq!((r.status, r.ended), (Status::Cancelled, Some(T0 + 50)));
    let q = h.run(queued).await;
    assert_eq!(q.status, Status::Cancelled);
    assert_eq!(q.reason.as_deref(), Some("stopped before it started"));
    assert_eq!(q.started, None);
    assert_eq!(h.fake.orders().len(), 1);
    // Stopping, it starts nothing more.
    assert_eq!(h.svc.run_now(APP, &a.id).await, Err(Error::Stopping));
    assert_eq!(h.tick_at(T0 + 2 * HOUR).await, None);
    h.settle().await;
    assert!(h.ledger(&c.id).await.is_empty());
}

#[tokio::test]
async fn how_a_run_ended_is_kept() {
    let h = harness(T0).await;
    let a = h.create(Trigger::Manual).await;
    h.fake.script(Ended {
        status: Status::Failed,
        reason: Some("the model was refused".into()),
        result: None,
        usage: None,
    });
    let failed = h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    let run = h.run(failed).await;
    assert_eq!(run.status, Status::Failed);
    assert_eq!(run.reason.as_deref(), Some("the model was refused"));
    assert_eq!((run.input_tokens, run.output_tokens), (None, None));
    assert_eq!(run.session, Some(session_of(failed)));

    h.fake.script(Ended {
        status: Status::Blocked,
        reason: Some("it asked for an approval".into()),
        result: Some("Can I send the mail?".into()),
        usage: Some((5, 6)),
    });
    let blocked = h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    let run = h.run(blocked).await;
    assert_eq!(run.status, Status::Blocked);
    assert_eq!(run.result.as_deref(), Some("Can I send the mail?"));
    assert_eq!((run.input_tokens, run.output_tokens), (Some(5), Some(6)));

    // A runner that ends without saying how is a failure.
    h.fake.script(Ended {
        status: Status::Running,
        reason: None,
        result: None,
        usage: None,
    });
    let unsaid = h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    let run = h.run(unsaid).await;
    assert_eq!(run.status, Status::Failed);
    assert_eq!(
        run.reason.as_deref(),
        Some("the run did not say how it ended")
    );

    // A long reply is kept cut to the longest result.
    h.fake.script(succeeded(&"é".repeat(10_000)));
    let long = h.svc.run_now(APP, &a.id).await.unwrap();
    h.settle().await;
    let result = h.run(long).await.result.unwrap();
    assert_eq!(result.len(), automations::store::MAX_RESULT);
    assert!(result.chars().all(|c| c == 'é'));
}
