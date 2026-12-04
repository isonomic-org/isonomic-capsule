// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use harness_core::PresetId;
use harness_host::ManualClock;

use super::*;
use crate::schedule::time::parse_local;
use crate::schedule::{FixedOffset, MAX_ACTIVE_PER_APP};

const NEW_YORK: i32 = -300;

fn at(text: &str) -> Millis {
    parse_local(text, NEW_YORK).unwrap()
}

fn book(now: &str) -> (Schedules, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(at(now)));
    let zone = Arc::new(FixedOffset {
        zone: "America/New_York".into(),
        minutes: NEW_YORK,
    });
    let store = ScheduleStore::in_memory().unwrap();
    (Schedules::new(store, clock.clone(), zone), clock)
}

fn new(when: When) -> NewSchedule {
    NewSchedule {
        preset: PresetId::from("chat"),
        model: None,
        title: None,
        prompt: "Summarise my week.".into(),
        when,
        created_by: None,
    }
}

fn chat() -> AppId {
    AppId::from("com.isonomic.chat")
}

#[test]
fn a_one_off_runs_once_at_its_time() {
    let (book, clock) = book("2026-12-04 08:00");
    let s = book
        .create(&chat(), new(When::At(at("2026-12-04 09:00"))))
        .unwrap();
    assert_eq!(s.id, "sch-1");
    assert_eq!(s.title, "Summarise my week.");
    assert_eq!(book.next_due().unwrap(), Some(at("2026-12-04 09:00")));
    assert!(book.claim_due().unwrap().is_empty(), "not yet");
    clock.advance(60 * 60_000);
    let claimed = book.claim_due().unwrap();
    assert_eq!(claimed.len(), 1);
    let (s, run) = &claimed[0];
    assert_eq!((s.state, s.next_at), (State::Done, None));
    assert_eq!((run.n, run.outcome), (1, Outcome::Started));
    assert!(book.claim_due().unwrap().is_empty(), "claimed once");
    assert_eq!(book.next_due().unwrap(), None);
}

#[test]
fn a_cron_rule_moves_on_and_missed_runs_come_as_one() {
    let (book, clock) = book("2026-12-04 08:00");
    let s = book
        .create(&chat(), new(When::Cron("0 9 * * *".into())))
        .unwrap();
    assert_eq!(s.next_at, Some(at("2026-12-04 09:00")));
    // The engine was off for three days.
    clock.advance(3 * 86_400_000 + 3 * 3_600_000);
    let claimed = book.claim_due().unwrap();
    assert_eq!(claimed.len(), 1, "one run for the missed ones");
    let (s, run) = &claimed[0];
    assert_eq!(run.due_at, at("2026-12-04 09:00"));
    assert_eq!(run.started_at, at("2026-12-07 11:00"));
    assert_eq!(s.next_at, Some(at("2026-12-08 09:00")));
    assert_eq!(s.state, State::Active);
    clock.advance(86_400_000);
    let (_, second) = &book.claim_due().unwrap()[0];
    assert_eq!(second.n, 2);
}

#[test]
fn a_bad_schedule_is_refused_in_words() {
    let (book, _) = book("2026-12-04 08:00");
    let past = book.create(&chat(), new(When::At(at("2026-12-03 08:00"))));
    assert!(matches!(past, Err(ScheduleError::Invalid(w)) if w.contains("already passed")));
    let rule = book.create(&chat(), new(When::Cron("0 9 * *".into())));
    assert!(matches!(rule, Err(ScheduleError::Invalid(w)) if w.contains("five fields")));
    let mut empty = new(When::At(at("2026-12-04 09:00")));
    empty.prompt = "  ".into();
    assert!(matches!(
        book.create(&chat(), empty),
        Err(ScheduleError::Invalid(_))
    ));
    // A time a moment ago is "now", not refused.
    let just = book.create(&chat(), new(When::At(at("2026-12-04 07:59"))));
    assert!(just.is_ok());
}

#[test]
fn an_app_reaches_only_its_own_schedules() {
    let (book, _) = book("2026-12-04 08:00");
    let notes = AppId::from("com.isonomic.notes");
    let s = book
        .create(&chat(), new(When::Cron("@daily".into())))
        .unwrap();
    assert_eq!(book.get(Some(&notes), &s.id), Err(ScheduleError::NotFound));
    assert_eq!(
        book.cancel(Some(&notes), &s.id),
        Err(ScheduleError::NotFound)
    );
    assert_eq!(book.runs(Some(&notes), &s.id), Err(ScheduleError::NotFound));
    assert!(book.list(Some(&notes)).unwrap().is_empty());
    assert_eq!(book.list(None).unwrap().len(), 1, "the shell sees all");
    let cancelled = book.cancel(None, &s.id).unwrap();
    assert_eq!(
        (cancelled.state, cancelled.next_at),
        (State::Cancelled, None)
    );
    assert_eq!(book.next_due().unwrap(), None);
    assert!(book.cancel(Some(&chat()), &s.id).is_ok(), "twice is fine");
}

#[test]
fn an_app_holds_a_bounded_number_of_active_schedules() {
    let (book, _) = book("2026-12-04 08:00");
    for _ in 0..MAX_ACTIVE_PER_APP {
        book.create(&chat(), new(When::Cron("@hourly".into())))
            .unwrap();
    }
    let more = book.create(&chat(), new(When::Cron("@hourly".into())));
    assert_eq!(more, Err(ScheduleError::TooMany));
    let other = book.create(
        &AppId::from("com.isonomic.notes"),
        new(When::Cron("@hourly".into())),
    );
    assert!(other.is_ok(), "the limit is per app");
    book.cancel(None, "sch-1").unwrap();
    assert!(book
        .create(&chat(), new(When::Cron("@hourly".into())))
        .is_ok());
}

#[test]
fn every_change_is_published_after_it_is_written() {
    let (book, clock) = book("2026-12-04 08:00");
    let mut changes = book.subscribe();
    let s = book
        .create(&chat(), new(When::At(at("2026-12-04 08:30"))))
        .unwrap();
    let Ok(Change::Schedule(heard)) = changes.try_recv() else {
        panic!("no change")
    };
    assert_eq!(book.get(None, &heard.id).unwrap(), s, "written first");
    clock.advance(30 * 60_000);
    book.claim_due().unwrap();
    assert!(matches!(changes.try_recv(), Ok(Change::Schedule(s)) if s.state == State::Done));
    let Ok(Change::Run(run)) = changes.try_recv() else {
        panic!("no run")
    };
    assert_eq!(book.runs(None, &s.id).unwrap(), vec![run]);
}

#[test]
fn a_run_an_engine_stopped_during_is_failed_not_sent_again() {
    let (book, clock) = book("2026-12-04 08:00");
    let s = book
        .create(&chat(), new(When::At(at("2026-12-04 08:01"))))
        .unwrap();
    clock.advance(60_000);
    assert_eq!(book.claim_due().unwrap().len(), 1);
    assert_eq!(book.recover().unwrap(), 1);
    let runs = book.runs(None, &s.id).unwrap();
    assert_eq!(runs[0].outcome, Outcome::Failed);
    assert!(runs[0].error.as_deref().unwrap().contains("stopped"));
    assert!(book.claim_due().unwrap().is_empty());
    assert_eq!(book.recover().unwrap(), 0);
}

#[test]
fn a_long_prompt_gets_a_short_title() {
    let long =
        "Look through everything I wrote this week and tell me which three things matter most";
    let title = default_title(long);
    assert!(
        title.ends_with('…') && title.chars().count() <= 61,
        "{title}"
    );
    assert_eq!(default_title("\n  Hello there \nmore"), "Hello there");
}

#[test]
fn a_cancel_between_reading_and_claiming_wins() {
    let (book, clock) = book("2026-12-04 08:00");
    let s = book
        .create(&chat(), new(When::Cron("@hourly".into())))
        .unwrap();
    clock.advance(60 * 60_000);
    // The scheduler reads the schedule as due ...
    let due = book.store.due(book.now()).unwrap();
    assert_eq!(due.len(), 1);
    let mut moved = due[0].clone();
    let due_at = moved.next_at.unwrap();
    moved.next_at = Some(due_at + 60 * 60_000);
    let run = Run {
        schedule: s.id.clone(),
        n: 1,
        due_at,
        started_at: book.now(),
        session: None,
        outcome: Outcome::Started,
        error: None,
    };
    // ... the person cancels it ...
    book.cancel(None, &s.id).unwrap();
    // ... and the claim that follows changes nothing.
    assert!(!book.store.claim(&moved, due_at, &run).unwrap());
    let s = book.get(None, &s.id).unwrap();
    assert_eq!((s.state, s.next_at), (State::Cancelled, None));
    assert!(book.runs(None, &s.id).unwrap().is_empty());
}

#[test]
fn a_claim_of_a_schedule_already_moved_on_changes_nothing() {
    let (book, clock) = book("2026-12-04 08:00");
    let s = book
        .create(&chat(), new(When::Cron("@hourly".into())))
        .unwrap();
    clock.advance(60 * 60_000);
    let stale = book.store.due(book.now()).unwrap().remove(0);
    let due_at = stale.next_at.unwrap();
    assert_eq!(book.claim_due().unwrap().len(), 1);
    let run = Run {
        schedule: s.id.clone(),
        n: 2,
        due_at,
        started_at: book.now(),
        session: None,
        outcome: Outcome::Started,
        error: None,
    };
    assert!(!book.store.claim(&stale, due_at, &run).unwrap());
    assert_eq!(book.runs(None, &s.id).unwrap().len(), 1, "claimed once");
}

#[test]
fn a_cancelled_schedule_is_never_claimed() {
    let (book, clock) = book("2026-12-04 08:00");
    let one_off = book
        .create(&chat(), new(When::At(at("2026-12-04 09:00"))))
        .unwrap();
    let rule = book
        .create(&chat(), new(When::Cron("*/5 * * * *".into())))
        .unwrap();
    book.cancel(None, &one_off.id).unwrap();
    book.cancel(None, &rule.id).unwrap();
    for _ in 0..3 {
        clock.advance(60 * 60_000);
        assert!(book.claim_due().unwrap().is_empty());
    }
    assert!(book.runs(None, &one_off.id).unwrap().is_empty());
    assert!(book.runs(None, &rule.id).unwrap().is_empty());
    assert_eq!(book.next_due().unwrap(), None);
}
