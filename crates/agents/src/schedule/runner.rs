// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The scheduler: when a schedule is due, it makes a new conversation for
//! the schedule's app from its preset and sends the prompt, as the app
//! would. The harness host runs the turn; the reply lands in that
//! conversation's log like any other.
//!
//! It sleeps until the next run is due or the book changes, and never
//! longer than [`MAX_NAP_MS`], so a wall clock that jumps (the computer
//! slept, or its clock was set) is noticed within that time.

use std::sync::Arc;

use harness_core::Block;
use harness_host::{AppKind, Caller, CreateOptions, Host, Input, Spawner};

use super::{Outcome, Run, Schedule, Schedules};

/// The longest the scheduler sleeps before it looks again.
pub const MAX_NAP_MS: u64 = 30_000;
/// The shortest: a store that keeps failing to move a schedule on is
/// retried at this pace, not in a busy loop.
const MIN_NAP_MS: u64 = 250;

pub struct Scheduler {
    host: Host,
    book: Arc<Schedules>,
    spawner: Arc<dyn Spawner>,
}

fn log(line: String) {
    capsule_core::log::line(&line);
}

impl Scheduler {
    pub fn new(host: Host, book: Arc<Schedules>, spawner: Arc<dyn Spawner>) -> Self {
        Self {
            host,
            book,
            spawner,
        }
    }

    /// Send every run due now, in the order they were due, and return them
    /// as they ended.
    pub async fn tick(&self) -> Vec<Run> {
        let claimed = match self.book.claim_due() {
            Ok(claimed) => claimed,
            Err(e) => {
                log(format!("schedules: could not claim due runs: {e}"));
                return Vec::new();
            }
        };
        let mut ran = Vec::with_capacity(claimed.len());
        for (schedule, run) in claimed {
            ran.push(self.send(&schedule, run).await);
        }
        ran
    }

    async fn send(&self, s: &Schedule, mut run: Run) -> Run {
        let who = Caller::app(s.owner.as_str(), AppKind::FirstParty);
        let opts = CreateOptions {
            title: Some(s.title.clone()),
            location_opt_in: false,
            limits: None,
            model: s.model.clone(),
        };
        let sent = match self.host.create_session(&who, &s.preset, opts).await {
            Err(e) => Err(format!(
                "its conversation could not be made: {}",
                crate::convert::error(e).message
            )),
            Ok(session) => {
                run.session = Some(session.clone());
                self.keep(&run);
                let input = Input {
                    content: vec![Block::Text {
                        text: s.prompt.clone(),
                    }],
                    client_ref: Some(format!("schedule:{}:{}", s.id, run.n)),
                };
                self.host
                    .send(&who, &session, input)
                    .await
                    .map(|_| ())
                    .map_err(|e| {
                        let e = crate::convert::error(e).message;
                        format!("the prompt could not be sent: {e}")
                    })
            }
        };
        match sent {
            Ok(()) => run.outcome = Outcome::Sent,
            Err(e) => {
                log(format!("schedules: run {} of {} failed: {e}", run.n, s.id));
                run.outcome = Outcome::Failed;
                run.error = Some(e);
            }
        }
        self.keep(&run);
        run
    }

    fn keep(&self, run: &Run) {
        if let Err(e) = self.book.record(run) {
            log(format!(
                "schedules: could not keep run {} of {}: {e}",
                run.n, run.schedule
            ));
        }
    }

    /// Fail runs a previous engine left half done, then send runs as they
    /// come due, for as long as the engine runs.
    pub async fn serve(self) {
        match self.book.recover() {
            Ok(0) => {}
            Ok(n) => log(format!("schedules: {n} run(s) were cut off by a stop")),
            Err(e) => log(format!("schedules: could not look for cut-off runs: {e}")),
        }
        loop {
            self.tick().await;
            let now = self.book.now();
            let nap = match self.book.next_due() {
                Ok(Some(at)) => at.saturating_sub(now).clamp(MIN_NAP_MS, MAX_NAP_MS),
                Ok(None) | Err(_) => MAX_NAP_MS,
            };
            tokio::select! {
                _ = self.book.changed() => {}
                _ = self.spawner.sleep(nap) => {}
            }
        }
    }

    /// [`Scheduler::serve`] on the engine's runtime.
    pub fn spawn(self) {
        let spawner = Arc::clone(&self.spawner);
        spawner.spawn(Box::pin(self.serve()));
    }
}
