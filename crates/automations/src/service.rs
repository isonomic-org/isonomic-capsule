// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The automations service: an app's automations kept in the registry,
//! the look at every schedule ([`Automations::tick`]) and the loop that
//! makes it ([`Automations::serve`]), and the runs it starts.
//!
//! Every change is written to the registry before anyone is told of it
//! ([`Automations::subscribe`]). Each call names the app it is for and
//! reaches only that app's automations.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use capsule_core::Clock;
use registry::Store;
use tokio::sync::{broadcast, watch, Notify, Semaphore};
use tokio::task::JoinHandle;

use crate::plan::{plan, Cause};
use crate::runner::AgentRunner;
use crate::spec::Spec;
use crate::store::{self, Automation, Run, Status};
use crate::trigger::{Schedule, Trigger};

/// The longest the loop waits between two looks at the schedules, so a
/// wake from sleep, or a clock that was set, is noticed soon after.
pub const MAX_WAIT: Duration = Duration::from_secs(30);

/// How many runs a page of the ledger holds at most.
pub const MAX_PAGE: u32 = 200;

/// How many fire times a preview gives at most.
pub const MAX_PREVIEW: usize = 20;

/// How much the service runs at once.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Agent runs at once, across every app; others wait their turn.
    pub concurrent_runs: usize,
    /// The longest [`Automations::serve`] goes without a look.
    pub most_between_looks: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            concurrent_runs: 2,
            most_between_looks: MAX_WAIT,
        }
    }
}

/// How long to wait before the next look, at `now`, when the next fire
/// of any automation is at `next`: until that fire (a second at least),
/// and never longer than `most`.
pub fn wait_for(next: Option<i64>, now: i64, most: Duration) -> Duration {
    match next {
        Some(at) => Duration::from_secs(at.saturating_sub(now).max(1) as u64).min(most),
        None => most,
    }
}

/// What went wrong with a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// No such automation or run for this app.
    NotFound,
    /// The description was refused; why, for the person.
    Invalid(String),
    /// A run of this automation is queued or running already.
    AlreadyRunning,
    /// The engine is stopping.
    Stopping,
    /// The registry failed.
    Store(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotFound => f.write_str("no such automation"),
            Error::Invalid(why) => write!(f, "the automation was refused: {why}"),
            Error::AlreadyRunning => f.write_str("a run of this automation is already going"),
            Error::Stopping => f.write_str("the engine is stopping"),
            Error::Store(e) => write!(f, "the registry failed: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Store(e.to_string())
    }
}

/// A run's status changed; sent once the change is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub app: String,
    pub automation: String,
    pub run: i64,
    pub status: Status,
}

/// The automations service. Cheap to clone.
#[derive(Clone)]
pub struct Automations {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) store: Store,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) runner: Arc<dyn AgentRunner>,
    pub(crate) slots: Arc<Semaphore>,
    changes: broadcast::Sender<Change>,
    /// Each run in hand, by number: what stops it.
    running: Mutex<HashMap<i64, watch::Sender<bool>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Told when a schedule may now fire sooner.
    wake: Notify,
    stopping: AtomicBool,
    most_between_looks: Duration,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Inner {
    pub(crate) fn publish(&self, automation: &Automation, run: i64, status: Status) {
        let _ = self.changes.send(Change {
            app: automation.app.clone(),
            automation: automation.id.clone(),
            run,
            status,
        });
    }

    fn finished(&self, run: i64) {
        lock(&self.running).remove(&run);
    }
}

impl Automations {
    /// The service on `store`. Runs an earlier engine left queued or
    /// running are marked interrupted, never started again.
    pub async fn open(
        store: Store,
        clock: Arc<dyn Clock>,
        runner: Arc<dyn AgentRunner>,
        limits: Limits,
    ) -> Result<Self, Error> {
        let now = clock.now_unix();
        let cut = store.write(move |c| store::interrupt_open(c, now)).await?;
        if cut > 0 {
            capsule_core::log::line(&format!(
                "automations: {cut} run(s) were cut off when the engine stopped"
            ));
        }
        let (changes, _) = broadcast::channel(256);
        let inner = Inner {
            store,
            clock,
            runner,
            slots: Arc::new(Semaphore::new(limits.concurrent_runs.max(1))),
            changes,
            running: Mutex::default(),
            tasks: Mutex::default(),
            wake: Notify::new(),
            stopping: AtomicBool::new(false),
            most_between_looks: limits.most_between_looks,
        };
        Ok(Self {
            inner: Arc::new(inner),
        })
    }

    /// Every run's changes from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.inner.changes.subscribe()
    }

    fn now(&self) -> i64 {
        self.inner.clock.now_unix()
    }

    /// Check a description as of now: a schedule that will never fire
    /// again (a time that has passed, the 30th of February) is refused.
    fn check(&self, spec: &Spec) -> Result<(), Error> {
        let schedule = spec.check().map_err(Error::Invalid)?;
        let never = match &spec.trigger {
            Trigger::Manual => false,
            _ => schedule.next_after(self.now()).is_none(),
        };
        match never {
            true => Err(Error::Invalid("the schedule never fires again".into())),
            false => Ok(()),
        }
    }

    /// Add an automation for `app`, on. Its schedule counts from now.
    pub async fn create(&self, app: &str, spec: Spec) -> Result<Automation, Error> {
        self.check(&spec)?;
        let (app, now) = (app.to_string(), self.now());
        let made = self
            .inner
            .store
            .write(move |c| {
                let id = store::insert(c, &app, &spec, now)?;
                store::get(c, &app, &id)
            })
            .await?;
        self.inner.wake.notify_one();
        made.ok_or(Error::NotFound)
    }

    /// Replace an automation's description. A changed schedule counts
    /// from now.
    pub async fn update(&self, app: &str, id: &str, spec: Spec) -> Result<Automation, Error> {
        self.check(&spec)?;
        let (app, id, now) = (app.to_string(), id.to_string(), self.now());
        let found = self
            .inner
            .store
            .write(move |c| match store::update(c, &app, &id, &spec, now)? {
                true => store::get(c, &app, &id),
                false => Ok(None),
            })
            .await?;
        self.inner.wake.notify_one();
        found.ok_or(Error::NotFound)
    }

    pub async fn get(&self, app: &str, id: &str) -> Result<Automation, Error> {
        let (app, id) = (app.to_string(), id.to_string());
        let found = self.inner.store.read(move |c| store::get(c, &app, &id));
        found.await?.ok_or(Error::NotFound)
    }

    /// `app`'s automations, oldest first.
    pub async fn list(&self, app: &str) -> Result<Vec<Automation>, Error> {
        let app = app.to_string();
        Ok(self
            .inner
            .store
            .read(move |c| store::list(c, Some(&app)))
            .await?)
    }

    /// Remove an automation and its ledger; a run of it still going is
    /// stopped. The sessions it ran in stay the app's.
    pub async fn remove(&self, app: &str, id: &str) -> Result<(), Error> {
        let open = self.runs(app, id, MAX_PAGE).await?;
        for run in open.iter().filter(|r| !r.status.ended()) {
            self.stop(run.n);
        }
        let (app, id) = (app.to_string(), id.to_string());
        let removed = self
            .inner
            .store
            .write(move |c| store::remove(c, &app, &id))
            .await?;
        removed.then_some(()).ok_or(Error::NotFound)
    }

    /// Turn an automation on or off. One turned on counts from now: what
    /// it was off for is not caught up.
    pub async fn set_enabled(&self, app: &str, id: &str, enabled: bool) -> Result<(), Error> {
        let (app, id, now) = (app.to_string(), id.to_string(), self.now());
        let found = self
            .inner
            .store
            .write(move |c| store::set_enabled(c, &app, &id, enabled, now))
            .await?;
        self.inner.wake.notify_one();
        found.then_some(()).ok_or(Error::NotFound)
    }

    /// Pass over an automation's fires until `until` (Unix seconds), or
    /// end a pause now (`None`). Fires passed over are not caught up.
    pub async fn pause_until(&self, app: &str, id: &str, until: Option<i64>) -> Result<(), Error> {
        let (app, id, now) = (app.to_string(), id.to_string(), self.now());
        let found = self
            .inner
            .store
            .write(move |c| store::set_paused(c, &app, &id, until, now))
            .await?;
        self.inner.wake.notify_one();
        found.then_some(()).ok_or(Error::NotFound)
    }

    /// The next `count` fire times from now, for the person to see.
    pub async fn next_fires(&self, app: &str, id: &str, count: usize) -> Result<Vec<i64>, Error> {
        let automation = self.get(app, id).await?;
        let schedule = automation.spec.check().map_err(Error::Invalid)?;
        let mut fires = Vec::new();
        let now = self.now();
        let mut at = automation
            .paused_until
            .map_or(now, |until| now.max(until - 1));
        while fires.len() < count.min(MAX_PREVIEW) {
            let Some(next) = schedule.next_after(at) else {
                break;
            };
            fires.push(next);
            at = next;
        }
        Ok(fires)
    }

    /// Start a run now, whatever the schedule says, and even while the
    /// automation is off or paused: how a person tries one out. The
    /// schedule does not move. Its run's number.
    pub async fn run_now(&self, app: &str, id: &str) -> Result<i64, Error> {
        if self.inner.stopping.load(Ordering::SeqCst) {
            return Err(Error::Stopping);
        }
        let automation = self.get(app, id).await?;
        let (id, now) = (automation.id.clone(), self.now());
        let queued = self
            .inner
            .store
            .write(move |c| store::insert_manual(c, &id, now))
            .await?;
        let n = queued.ok_or(Error::AlreadyRunning)?;
        self.inner.publish(&automation, n, Status::Queued);
        self.start(automation, n, now, Cause::Manual);
        Ok(n)
    }

    /// The newest `limit` rows of an automation's ledger, newest first.
    pub async fn runs(&self, app: &str, id: &str, limit: u32) -> Result<Vec<Run>, Error> {
        let automation = self.get(app, id).await?;
        let limit = limit.clamp(1, MAX_PAGE);
        let found = self
            .inner
            .store
            .read(move |c| store::runs(c, &automation.id, limit));
        Ok(found.await?)
    }

    /// One run of one of `app`'s automations.
    pub async fn run(&self, app: &str, n: i64) -> Result<Run, Error> {
        let app = app.to_string();
        let found = self.inner.store.read(move |c| store::get_run(c, &app, n));
        found.await?.ok_or(Error::NotFound)
    }

    /// Stop a run that is queued or running. It ends as cancelled.
    pub async fn cancel(&self, app: &str, n: i64) -> Result<(), Error> {
        let run = self.run(app, n).await?;
        if !self.stop(run.n) {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    fn stop(&self, n: i64) -> bool {
        match lock(&self.inner.running).get(&n) {
            Some(stop) => {
                let _ = stop.send(true);
                true
            }
            None => false,
        }
    }

    pub(crate) fn start(&self, automation: Automation, n: i64, at: i64, cause: Cause) {
        let (stop, stopped) = watch::channel(false);
        // Under the lock `shutdown` stops every run in hand under, and
        // after it set `stopping`: a run either is stopped there or sees
        // `stopping` here, and its task is among those `settled` waits for
        // once `shutdown` has the lock. Only here are both locks held, in
        // this order.
        let mut running = lock(&self.inner.running);
        if self.inner.stopping.load(Ordering::SeqCst) {
            let _ = stop.send(true);
        }
        running.insert(n, stop);
        let inner = Arc::clone(&self.inner);
        let task = tokio::spawn(async move {
            crate::execute::carry_out(&inner, &automation, n, at, cause, stopped).await;
            inner.finished(n);
        });
        let mut tasks = lock(&self.inner.tasks);
        tasks.retain(|t| !t.is_finished());
        tasks.push(task);
    }

    /// Look at every schedule now: start what is due, record what was
    /// missed. The time of the next fire of any automation, if one is known.
    pub async fn tick(&self) -> Result<Option<i64>, Error> {
        if self.inner.stopping.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let now = self.now();
        let all = self.inner.store.read(|c| store::list(c, None)).await?;
        let mut next: Option<i64> = None;
        let mut soonest = |at: i64| next = Some(next.map_or(at, |n| n.min(at)));
        for automation in all.into_iter().filter(|a| a.enabled) {
            let Ok(schedule) = automation.spec.check() else {
                continue;
            };
            let mut from = automation.checked_until;
            match automation.paused_until {
                Some(until) if until > now => {
                    soonest(until);
                    continue;
                }
                // A fire at the pause's very end is not passed over.
                Some(until) => from = from.max(until - 1),
                None => {}
            }
            let mut decided = plan(&schedule, automation.spec.missed, from, now);
            // A one-time automation whose time went by unlooked at (in a
            // pause, or longer ago than a look reaches back) never fires:
            // it is recorded as missed, and so turned off.
            if let Schedule::Once(at) = &schedule {
                let at = *at;
                if at <= now && decided.run.is_none() && decided.missed.is_none() {
                    decided.missed = Some(crate::plan::Missed {
                        newest: at,
                        count: 1,
                    });
                }
            }
            if decided.run.is_some() || decided.missed.is_some() {
                // One automation's failed write does not keep the rest
                // from being looked at.
                if let Err(e) = self.record(&automation, decided).await {
                    capsule_core::log::line(&format!(
                        "automations: could not record a look at {}: {e}",
                        automation.id
                    ));
                }
            }
            if let Some(at) = schedule.next_after(now) {
                soonest(at);
            }
        }
        Ok(next)
    }

    async fn record(
        &self,
        automation: &Automation,
        decided: crate::plan::Plan,
    ) -> Result<(), Error> {
        let once = matches!(automation.spec.trigger, Trigger::Once { .. });
        let (id, expected) = (automation.id.clone(), automation.checked_until);
        let looked = self
            .inner
            .store
            .write(move |c| {
                let (until, missed, run) = (decided.checked_until, decided.missed, decided.run);
                store::record_look(c, &id, expected, until, missed, run, once)
            })
            .await?;
        for n in looked.skipped {
            self.inner.publish(automation, n, Status::Skipped);
        }
        if let (Some(n), Some((at, cause))) = (looked.queued, decided.run) {
            self.inner.publish(automation, n, Status::Queued);
            self.start(automation.clone(), n, at, cause);
        }
        Ok(())
    }

    /// Look at the schedules until `stop` resolves: at each fire, at
    /// once after a change, and at least every [`MAX_WAIT`]
    /// ([`Limits::most_between_looks`]).
    pub async fn serve(&self, stop: impl Future<Output = ()>) {
        self.serve_after(std::future::ready(()), stop).await
    }

    /// [`Automations::serve`], with the first look once `ready` resolves:
    /// for the engine, once its services' start has settled, so a run
    /// caught up at the start finds them up.
    pub async fn serve_after(
        &self,
        ready: impl Future<Output = ()>,
        stop: impl Future<Output = ()>,
    ) {
        tokio::pin!(stop);
        tokio::select! {
            _ = &mut stop => return,
            _ = ready => {}
        }
        loop {
            let next = match self.tick().await {
                Ok(next) => next,
                Err(e) => {
                    capsule_core::log::line(&format!("automations: could not look: {e}"));
                    None
                }
            };
            let wait = wait_for(next, self.now(), self.inner.most_between_looks);
            tokio::select! {
                _ = &mut stop => return,
                _ = tokio::time::sleep(wait) => {}
                _ = self.inner.wake.notified() => {}
            }
        }
    }

    /// Start nothing more, stop every run in hand and wait for each to
    /// write how it ended.
    pub async fn shutdown(&self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
        for stop in lock(&self.inner.running).values() {
            let _ = stop.send(true);
        }
        self.settled().await;
    }

    /// Wait until every run started so far has ended and been written.
    pub async fn settled(&self) {
        loop {
            let tasks: Vec<JoinHandle<()>> = std::mem::take(&mut *lock(&self.inner.tasks));
            if tasks.is_empty() {
                return;
            }
            for task in tasks {
                let _ = task.await;
            }
        }
    }
}
