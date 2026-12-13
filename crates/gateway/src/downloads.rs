// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Model downloads (isonomic-sdk #26): the engine owns each one, so any
//! window can follow it, leave, and attach again.
//!
//! A download runs in the engine (`crate::fetch`): the file arrives as
//! `<name>.part`, continues from there after a quit, sleep or lost
//! connection, and is renamed into the model directory only once its
//! checksum matches, so a model is only ever installed whole. The
//! latest progress sits in a watch channel. A follower is sent where the
//! download stands at once, then every change, and the event with an
//! `outcome` is the last. Cancel takes the model, since several windows may
//! follow one download.
//!
//! A cancelled download stops at its next safe point, between two writes,
//! never in the middle of one. Each model's part file is held by one run at
//! a time: a download started again at once waits for the cancelled run to
//! let go of the part, and so does `models.remove` deleting it. Each run has
//! a number, so a run that ends late never takes a newer run's place.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use broker::agents::Starter;
use isonomic_model_library::ModelEntry;
use isonomic_proto::models::{DownloadOutcome, DownloadProgress};
use isonomic_proto::{ErrorCode, Event, ServerMessage, WireError};
use tokio::sync::watch;

use crate::fetch::Stall;

struct Running {
    progress: watch::Sender<DownloadProgress>,
    /// Set to stop the run at its next safe point.
    cancel: watch::Sender<bool>,
    run: u64,
}

/// One model's part file, held by whoever writes or deletes it.
type PartLock = Arc<tokio::sync::Mutex<()>>;

pub struct Downloads {
    running: Arc<Mutex<HashMap<String, Running>>>,
    parts: Mutex<HashMap<String, PartLock>>,
    runs: AtomicU64,
    client: reqwest::Client,
}

impl Default for Downloads {
    fn default() -> Self {
        Self {
            running: Arc::default(),
            parts: Mutex::default(),
            runs: AtomicU64::new(0),
            client: crate::redirects::download_client(),
        }
    }
}

/// `stall`, ended early too once `cancel` is set: a fetch stops where it
/// would stop for a stall, between writes.
fn or_cancelled(stall: Stall, cancel: watch::Receiver<bool>) -> Stall {
    Arc::new(move || {
        let (stalled, mut cancel) = (stall(), cancel.clone());
        Box::pin(async move {
            tokio::select! {
                () = stalled => {}
                _ = cancel.wait_for(|set| *set) => {}
            }
        })
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn progress(model: &str, received: u64, total: Option<u64>) -> DownloadProgress {
    DownloadProgress {
        model: model.to_string(),
        received_bytes: received,
        // Absent when unknown, never 0.
        total_bytes: total.filter(|t| *t > 0),
        outcome: None,
        error: None,
    }
}

fn finished(mut p: DownloadProgress, outcome: DownloadOutcome) -> DownloadProgress {
    p.outcome = Some(outcome);
    p
}

/// Send `first`, then each change of `watch`, until one has an outcome.
fn follow(
    first: Option<DownloadProgress>,
    rx: Option<watch::Receiver<DownloadProgress>>,
) -> Starter {
    Box::new(move |subscription: u64, outbox: broker::Outbox| {
        tokio::spawn(async move {
            let send = |p: DownloadProgress| ServerMessage::Event {
                subscription,
                event: Event::DownloadProgress(p),
            };
            if let Some(first) = first {
                let last = first.outcome.is_some();
                if outbox.send(send(first)).await.is_err() || last {
                    return;
                }
            }
            let Some(mut rx) = rx else { return };
            while rx.changed().await.is_ok() {
                let now = rx.borrow_and_update().clone();
                let last = now.outcome.is_some();
                if outbox.send(send(now)).await.is_err() || last {
                    return;
                }
            }
        })
    })
}

impl Downloads {
    /// Where `model`'s download stands, if one is running.
    pub fn received(&self, model: &str) -> Option<DownloadProgress> {
        lock(&self.running)
            .get(model)
            .map(|r| r.progress.borrow().clone())
    }

    /// Bytes the running downloads, `except`'s aside, still have to
    /// write: room on the disk they will take.
    pub fn still_needed(&self, except: &str) -> u64 {
        lock(&self.running)
            .iter()
            .filter(|(model, _)| model.as_str() != except)
            .map(|(_, r)| {
                let now = r.progress.borrow();
                let total = now.total_bytes.unwrap_or(0);
                total.saturating_sub(now.received_bytes)
            })
            .fold(0, u64::saturating_add)
    }

    /// `model`'s part file, to hold while writing or deleting it.
    pub fn part(&self, model: &str) -> PartLock {
        let mut parts = lock(&self.parts);
        Arc::clone(parts.entry(model.to_string()).or_default())
    }

    /// `models.download` for an entry not yet installed: attach to the
    /// running download, or start one into `dir`.
    pub fn start(
        &self,
        entry: &ModelEntry,
        spec: isonomic_model_library::ModelSpec,
        dir: std::path::PathBuf,
        stall: Stall,
    ) -> (Option<u64>, Starter) {
        let model = entry.meta.id.as_str().to_string();
        let known = Some(entry.meta.size_bytes).filter(|s| *s > 0);
        let mut running = lock(&self.running);
        if let Some(r) = running.get(&model) {
            let now = r.progress.borrow().clone();
            return (
                now.total_bytes,
                follow(Some(now), Some(r.progress.subscribe())),
            );
        }
        let already = crate::fetch::part_len(&dir, &spec);
        let (tx, rx) = watch::channel(progress(&model, already, known));
        let (cancel, cancelled) = watch::channel(false);
        let stall = or_cancelled(stall, cancelled);
        let run = self.runs.fetch_add(1, Ordering::SeqCst);
        let part = self.part(&model);
        let client = self.client.clone();
        let all = Arc::clone(&self.running);
        let updates = tx.clone();
        let id = model.clone();
        tokio::spawn(async move {
            // After a run cancelled just before has let go of the part.
            let _part = part.lock_owned().await;
            let mut reporter = Report::new(&id, &updates, known);
            let mut report = |bytes: u64, of: Option<u64>| reporter.report(bytes, of);
            let result = crate::fetch::fetch(&client, &spec, &dir, &stall, &mut report).await;
            let total = reporter.total;
            let received = updates.borrow().received_bytes;
            let last = match result {
                Ok(_) => finished(
                    progress(&id, total.unwrap_or(received), total),
                    DownloadOutcome::Installed,
                ),
                Err(e) => {
                    let mut p = finished(progress(&id, received, total), DownloadOutcome::Failed);
                    p.error = Some(WireError::new(ErrorCode::ModelUnavailable, e.to_string()));
                    p
                }
            };
            // Finished: no longer running, then tell every follower. A run
            // cancelled meanwhile was told its end already, and its place
            // may be a newer run's.
            let mut running = lock(&all);
            if running.get(&id).is_some_and(|r| r.run == run) {
                running.remove(&id);
                drop(running);
                updates.send_replace(last);
            }
        });
        let started = Running {
            progress: tx,
            cancel,
            run,
        };
        running.insert(model, started);
        (known, follow(None, Some(rx)))
    }

    /// `models.download_cancel`: stop it and end every follower cancelled.
    pub fn cancel(&self, model: &str) -> Result<(), WireError> {
        let Some(r) = lock(&self.running).remove(model) else {
            let message = format!("{model} is not downloading");
            return Err(WireError::new(ErrorCode::NotDownloading, message));
        };
        r.cancel.send_replace(true);
        r.progress
            .send_modify(|now| now.outcome = Some(DownloadOutcome::Cancelled));
        Ok(())
    }
}

/// What a download tells its followers as bytes arrive: the bytes so far,
/// and the total once the server said it.
struct Report<'a> {
    id: &'a str,
    updates: &'a watch::Sender<DownloadProgress>,
    total: Option<u64>,
}

impl<'a> Report<'a> {
    fn new(id: &'a str, updates: &'a watch::Sender<DownloadProgress>, known: Option<u64>) -> Self {
        Self {
            id,
            updates,
            total: known,
        }
    }

    /// `bytes` received of `of` (or of the total known before); never
    /// after the download's end was told.
    fn report(&mut self, bytes: u64, of: Option<u64>) {
        self.total = of.or(self.total);
        unless_ended(self.updates, progress(self.id, bytes, self.total));
    }
}

/// Tell `next` unless the download's end was told already: a write that
/// finishes after a cancel must not take the cancel's place.
fn unless_ended(updates: &watch::Sender<DownloadProgress>, next: DownloadProgress) -> bool {
    updates.send_if_modified(|now| match now.outcome {
        Some(_) => false,
        None => {
            *now = next;
            true
        }
    })
}

/// The single event an installed model's `models.download` gets.
pub fn already_installed(entry: &ModelEntry) -> (Option<u64>, Starter) {
    let size = Some(entry.meta.size_bytes).filter(|s| *s > 0);
    let id = entry.meta.id.as_str();
    let done = finished(
        progress(id, entry.meta.size_bytes, size),
        DownloadOutcome::Installed,
    );
    (size, follow(Some(done), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_after_the_end_is_not_told() {
        let (tx, mut rx) = watch::channel(progress("m", 10, Some(100)));
        assert!(unless_ended(&tx, progress("m", 20, Some(100))));
        tx.send_modify(|now| now.outcome = Some(DownloadOutcome::Cancelled));
        rx.mark_unchanged();
        // A write that lands after the cancel.
        assert!(!unless_ended(&tx, progress("m", 30, Some(100))));
        assert!(!rx.has_changed().unwrap());
        let now = rx.borrow().clone();
        assert_eq!(now.outcome, Some(DownloadOutcome::Cancelled));
        assert_eq!(now.received_bytes, 20);
    }

    #[test]
    fn the_progress_callback_tells_bytes_and_keeps_quiet_after_a_cancel() {
        let (tx, mut rx) = watch::channel(progress("m", 0, None));
        let mut reporter = Report::new("m", &tx, None);
        reporter.report(10, None);
        assert_eq!(rx.borrow_and_update().received_bytes, 10);
        reporter.report(20, Some(100));
        reporter.report(30, None);
        let now = rx.borrow_and_update().clone();
        assert_eq!((now.received_bytes, now.total_bytes), (30, Some(100)));
        assert_eq!(reporter.total, Some(100), "the total is remembered");
        // The download is cancelled; bytes still arriving are not told.
        tx.send_modify(|now| now.outcome = Some(DownloadOutcome::Cancelled));
        rx.mark_unchanged();
        reporter.report(40, None);
        assert!(!rx.has_changed().unwrap());
        let now = rx.borrow().clone();
        assert_eq!(now.outcome, Some(DownloadOutcome::Cancelled));
        assert_eq!(now.received_bytes, 30);
    }
}
