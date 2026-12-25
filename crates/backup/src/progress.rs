// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A save's or a fetch's progress, sent to the shell a few times a second
//! at most, and the stop a fetch is asked for.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use archive::Watch;
use isonomic_proto::backup::Work;

use crate::{Inner, Run};

/// The shortest time between two progress events.
const EVERY: Duration = Duration::from_millis(250);

pub(crate) struct Progress {
    inner: Arc<Inner>,
    stop: Arc<AtomicBool>,
    last: Mutex<Option<Instant>>,
}

impl Progress {
    /// Marks `what` as running, unless something runs already: then `None`.
    pub(crate) fn start(inner: &Arc<Inner>, what: Work) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut running = inner.running.lock().unwrap_or_else(|p| p.into_inner());
            if running.is_some() {
                return None;
            }
            *running = Some(Run {
                what,
                done: 0,
                total: None,
                stop: Arc::clone(&stop),
            });
        }
        inner.changed();
        Some(Self {
            inner: Arc::clone(inner),
            stop,
            last: Mutex::new(None),
        })
    }
}

impl Watch for Progress {
    fn moved(&self, done: u64, total: Option<u64>) {
        if let Some(run) = self
            .inner
            .running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_mut()
        {
            run.done = done;
            run.total = total.or(run.total);
        }
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_none_or(|at| at.elapsed() >= EVERY) {
            *last = Some(Instant::now());
            drop(last);
            self.inner.changed();
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

impl Drop for Progress {
    /// It ends however the work ended. What it came to is the caller's to
    /// keep and send.
    fn drop(&mut self) {
        *self.inner.running.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}
