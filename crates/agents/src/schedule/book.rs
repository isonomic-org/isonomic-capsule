// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The book of schedules: checks a new one, keeps it, and tells the
//! scheduler and any subscriber of each change, always after the change is
//! written (persist, then publish).
//!
//! An owner of `None` is the shell, which reaches every app's schedules;
//! an app reaches only its own, and another app's is answered as if it did
//! not exist.

use std::sync::Arc;

use harness_core::{AppId, Clock, Millis};
use tokio::sync::{broadcast, Notify};

use super::{
    Cron, NewSchedule, Offset, Outcome, Run, Schedule, ScheduleError, ScheduleStore, State, When,
    MAX_PROMPT_BYTES, MAX_TITLE_CHARS, PAST_GRACE_MS,
};

/// A change, as a subscriber hears it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A schedule was made, moved on, finished or cancelled.
    Schedule(Schedule),
    /// A run began, was sent or failed.
    Run(Run),
}

pub struct Schedules {
    store: ScheduleStore,
    clock: Arc<dyn Clock>,
    zone: Arc<dyn Offset>,
    wake: Notify,
    changes: broadcast::Sender<Change>,
}

/// The title a schedule gets when none is given: the prompt's first line,
/// cut at a word.
fn default_title(prompt: &str) -> String {
    let line = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let line = line.trim();
    if line.chars().count() <= 60 {
        return line.to_string();
    }
    let cut: String = line.chars().take(60).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end())
}

fn invalid(why: impl Into<String>) -> ScheduleError {
    ScheduleError::Invalid(why.into())
}

impl Schedules {
    pub fn new(store: ScheduleStore, clock: Arc<dyn Clock>, zone: Arc<dyn Offset>) -> Self {
        Self {
            store,
            clock,
            zone,
            wake: Notify::new(),
            changes: broadcast::channel(256).0,
        }
    }

    pub fn now(&self) -> Millis {
        self.clock.now_ms()
    }

    /// The person's zone, as schedules read local times.
    pub fn zone(&self) -> &dyn Offset {
        self.zone.as_ref()
    }

    /// Every change from now on. A subscriber that falls behind misses
    /// changes (`Lagged`) and can list again.
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    fn publish(&self, change: Change) {
        let _ = self.changes.send(change);
    }

    /// The next time `when` names after now, or why it never runs.
    fn first_run(&self, when: &When, now: Millis) -> Result<Millis, ScheduleError> {
        match when {
            When::At(at) if at.saturating_add(PAST_GRACE_MS) < now => Err(invalid(
                "that time has already passed; give a time in the future",
            )),
            When::At(at) => Ok(*at),
            When::Cron(rule) => Cron::parse(rule)
                .map_err(invalid)?
                .next_after(now, self.zone.offset_minutes(now))
                .ok_or_else(|| invalid(format!("\"{rule}\" never runs"))),
        }
    }

    /// Make a schedule owned by `owner`.
    pub fn create(&self, owner: &AppId, new: NewSchedule) -> Result<Schedule, ScheduleError> {
        let prompt = new.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(invalid("the prompt is empty"));
        }
        if prompt.len() > MAX_PROMPT_BYTES {
            return Err(invalid(format!(
                "the prompt is longer than {MAX_PROMPT_BYTES} bytes"
            )));
        }
        let title = match new.title.as_deref().map(str::trim) {
            Some(t) if !t.is_empty() => t.to_string(),
            _ => default_title(&prompt),
        };
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(invalid(format!(
                "the title is longer than {MAX_TITLE_CHARS} characters"
            )));
        }
        let now = self.now();
        let next_at = self.first_run(&new.when, now)?;
        let schedule = self.store.insert(Schedule {
            id: String::new(),
            owner: owner.clone(),
            preset: new.preset,
            model: new.model,
            title,
            prompt,
            when: new.when,
            created_at: now,
            created_by: new.created_by,
            next_at: Some(next_at),
            state: State::Active,
        })?;
        self.wake.notify_one();
        self.publish(Change::Schedule(schedule.clone()));
        Ok(schedule)
    }

    /// The schedules `owner` reaches, oldest first.
    pub fn list(&self, owner: Option<&AppId>) -> Result<Vec<Schedule>, ScheduleError> {
        self.store.list(owner)
    }

    /// One schedule, if `owner` reaches it.
    pub fn get(&self, owner: Option<&AppId>, id: &str) -> Result<Schedule, ScheduleError> {
        match self.store.get(id)? {
            Some(s) if owner.is_none_or(|o| o == &s.owner) => Ok(s),
            _ => Err(ScheduleError::NotFound),
        }
    }

    /// Cancel a schedule: it never runs again. A run already sent goes on
    /// in its conversation. Cancelling twice, or a finished one-off, is
    /// not an error.
    pub fn cancel(&self, owner: Option<&AppId>, id: &str) -> Result<Schedule, ScheduleError> {
        let mut s = self.get(owner, id)?;
        if s.state == State::Active {
            s.state = State::Cancelled;
            s.next_at = None;
            self.store.put(&s)?;
            self.wake.notify_one();
            self.publish(Change::Schedule(s.clone()));
        }
        Ok(s)
    }

    /// The runs of a schedule `owner` reaches, the first first.
    pub fn runs(&self, owner: Option<&AppId>, id: &str) -> Result<Vec<Run>, ScheduleError> {
        self.get(owner, id)?;
        self.store.runs(id)
    }

    /// When the next active schedule is due.
    pub fn next_due(&self) -> Result<Option<Millis>, ScheduleError> {
        self.store.next_due()
    }

    /// Have the scheduler look again now: the computer woke, or its clock
    /// was set.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Wait until the book changes.
    pub(crate) async fn changed(&self) {
        self.wake.notified().await
    }

    /// Claim every run due now. Each schedule moves on before its run is
    /// sent: a one-off is done, a cron rule's next time is the first after
    /// now, so runs missed while the engine was stopped come as one.
    pub(crate) fn claim_due(&self) -> Result<Vec<(Schedule, Run)>, ScheduleError> {
        let now = self.now();
        let mut claimed = Vec::new();
        for mut s in self.store.due(now)? {
            let Some(due_at) = s.next_at else { continue };
            let next = match &s.when {
                When::At(_) => None,
                When::Cron(rule) => Cron::parse(rule)
                    .ok()
                    .and_then(|c| c.next_after(now, self.zone.offset_minutes(now))),
            };
            s.next_at = next;
            if next.is_none() {
                s.state = State::Done;
            }
            let claim = self.store.run_count(&s.id).and_then(|count| {
                let run = Run {
                    schedule: s.id.clone(),
                    n: count + 1,
                    due_at,
                    started_at: now,
                    session: None,
                    outcome: Outcome::Started,
                    error: None,
                };
                self.store
                    .claim(&s, due_at, &run)
                    .map(|claimed| claimed.then_some(run))
            });
            // One schedule the store fails on stays due and is tried
            // again; the runs already claimed still go out. One cancelled
            // (or moved on) since it was read is left as it is.
            let run = match claim {
                Ok(Some(run)) => run,
                Ok(None) => continue,
                Err(e) => {
                    capsule_core::log::line(&format!("schedules: could not claim {}: {e}", s.id));
                    continue;
                }
            };
            self.publish(Change::Schedule(s.clone()));
            self.publish(Change::Run(run.clone()));
            claimed.push((s, run));
        }
        Ok(claimed)
    }

    /// Keep a run's progress, then tell subscribers.
    pub(crate) fn record(&self, run: &Run) -> Result<(), ScheduleError> {
        self.store.put_run(run)?;
        self.publish(Change::Run(run.clone()));
        Ok(())
    }

    /// Runs an engine claimed and stopped during are failed, never sent a
    /// second time: a run is sent at most once. Their count.
    pub(crate) fn recover(&self) -> Result<usize, ScheduleError> {
        let unfinished = self.store.unfinished()?;
        for mut run in unfinished.iter().cloned() {
            run.outcome = Outcome::Failed;
            run.error = Some(match run.session {
                None => "the engine stopped before this run was sent".into(),
                Some(_) => "the engine stopped while this run was being sent; \
                            its conversation may hold the prompt"
                    .into(),
            });
            self.record(&run)?;
        }
        Ok(unfinished.len())
    }
}

#[cfg(test)]
#[path = "book_tests.rs"]
mod tests;
