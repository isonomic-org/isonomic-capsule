// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The model setup: `models.catalogue` lists every local model with a
//! label for this machine, and `models.remove` uninstalls one. A model that
//! always reasons is not offered where reasoning is always off; one already
//! installed there is listed as not fitting, with the reason.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use isonomic_inference_core::Capability;
use isonomic_model_library::ModelEntry;
use isonomic_proto::models::{CatalogueEntry, ModelState};
use isonomic_proto::{ErrorCode, WireError};
use isonomic_provider::LocalLlama;

use crate::fit::{fit, MachineFit};
use crate::Gateway;

impl Gateway {
    /// What the fit rules read about this machine.
    fn machine_fit(&self) -> MachineFit {
        let slow_limit = self
            .catalogue()
            .get(crate::SLOW_CHAT_MODEL)
            .map(|e| e.meta.size_bytes)
            .unwrap_or(3 << 30);
        let mut fit = MachineFit::new(&self.machine, self.catalogue().slow(), slow_limit);
        fit.floor_bytes = self.memory_floor;
        fit
    }

    /// `models.catalogue`: every model in the manifest, of every kind,
    /// installed or not, each with its state, its label for this machine
    /// and what the catalogue records of it. The manifest is the only
    /// source of local models, so an installed model is always one of its
    /// entries. A model whose licence sets limits on commercial use is not
    /// offered; one already installed stays listed, so it can be removed.
    pub fn catalogue_entries(&self) -> Vec<CatalogueEntry> {
        let machine = self.machine_fit();
        let recommended = self.recommended_id();
        self.catalogue()
            .entries()
            .iter()
            // A model that could not answer on this machine, or whose
            // licence sets limits, is not offered; one already on it stays
            // listed, so it can be removed.
            .filter(|e| self.offered(e) || self.state(e) != ModelState::NotInstalled)
            .map(|e| {
                let id = e.meta.id.as_str();
                let chat = e.meta.supports(Capability::Chat);
                let (fits, reason) = if self.answers_here(e) {
                    fit(&machine, e.meta.size_bytes, chat, e.min_ram_gb)
                } else {
                    (false, crate::CANNOT_ANSWER_HERE.to_string())
                };
                let marked = recommended.as_deref() == Some(id);
                let detail = crate::catalogue::detail(e, self.state(e), marked);
                let mut entry = CatalogueEntry::new(detail, fits);
                entry.about = e.about.clone();
                entry.publisher = e.publisher.clone();
                entry.fit_reason = Some(reason);
                entry.facts = self.catalogue().facts().of(e);
                entry
            })
            .collect()
    }

    /// Whether `models.catalogue` offers `entry` to install: it can answer
    /// here and its licence is one for the picked list.
    fn offered(&self, entry: &ModelEntry) -> bool {
        self.answers_here(entry) && self.catalogue().facts().picked(entry)
    }

    /// `models.remove`: delete an installed model's file. A model whose
    /// worker runs is unloaded first; a chat that needs it again gets
    /// `model_unavailable` until it is downloaded again. A model not
    /// installed whose download was cancelled has its part deleted.
    pub async fn remove(&self, id: &str) -> Result<(), WireError> {
        let entry: &ModelEntry = self
            .catalogue()
            .get(id)
            .ok_or_else(|| WireError::new(ErrorCode::UnknownModel, format!("no model {id}")))?;
        if self.state(entry) == ModelState::Downloading {
            let message = format!("{id} is downloading; cancel the download first");
            return Err(WireError::new(ErrorCode::DownloadRunning, message));
        }
        if !self.catalogue().installed(entry) {
            return self.remove_part(entry).await;
        }
        // From here until the file is gone no worker is made for it; one a
        // call already holds is stopped by that call (`unless_gone`).
        let worker = {
            let mut workers = self.workers.lock().unwrap_or_else(|p| p.into_inner());
            self.lock_removing().insert(id.to_string());
            workers.remove(id)
        };
        let _removing = Removing(self, id);
        if let Some(worker) = worker {
            worker.supervisor().stop().await;
        }
        let path = self.catalogue().path(entry);
        std::fs::remove_file(&path).map_err(|e| {
            let message = format!("could not delete the file of {id}: {e}");
            WireError::new(ErrorCode::Internal, message)
        })?;
        capsule_core::log::line(&format!("models: removed {id}"));
        Ok(())
    }

    /// What a cancelled or failed download left of `entry`, deleted once
    /// no run holds it; `not_installed` when there is none.
    async fn remove_part(&self, entry: &ModelEntry) -> Result<(), WireError> {
        let id = entry.meta.id.as_str();
        let part = crate::fetch::part_path(self.catalogue().dir(), &(self.source)(entry));
        let not_installed = || {
            let message = format!("{id} is not installed");
            WireError::new(ErrorCode::NotInstalled, message)
        };
        if !part.exists() {
            return Err(not_installed());
        }
        let _held = self.downloads.part(id).lock_owned().await;
        // A download started again meanwhile waits for the part; it then
        // starts from nothing.
        match std::fs::remove_file(&part) {
            Ok(()) => {
                capsule_core::log::line(&format!("models: removed the partial download of {id}"));
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(not_installed()),
            Err(e) => Err(WireError::new(
                ErrorCode::Internal,
                format!("could not delete the partial download of {id}: {e}"),
            )),
        }
    }

    fn lock_removing(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<String>> {
        self.removing.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether `models.remove` is taking `id` away now.
    pub(crate) fn is_removing(&self, id: &str) -> bool {
        self.lock_removing().contains(id)
    }

    /// Stop every model worker, for the engine's shutdown: each gets its
    /// stop signal and its grace, as when a model is removed. From here on
    /// the gateway starts none: a `models` call on a connection that is
    /// still open is answered `model_unavailable`. Last, the remote usage
    /// book is written as it is, so a count whose write was still queued
    /// is not lost.
    pub async fn shutdown(&self) {
        let workers: Vec<_> = {
            let mut workers = self.workers.lock().unwrap_or_else(|p| p.into_inner());
            self.stopping.store(true, Ordering::SeqCst);
            workers.drain().collect()
        };
        for (id, worker) in workers {
            worker.supervisor().stop().await;
            capsule_core::log::line(&format!("models: stopped the worker of {id}"));
        }
        if let Some(book) = self.remote_usage() {
            book.flush();
        }
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// After a call on `worker`: a call that had its worker before the
    /// shutdown drained them may have started it again since, because a
    /// worker starts on use. Such a call stops the worker itself and is
    /// refused, so none outlives the shutdown.
    pub(crate) async fn unless_stopping(&self, worker: &LocalLlama) -> Result<(), WireError> {
        if !self.is_stopping() {
            return Ok(());
        }
        worker.supervisor().stop().await;
        Err(stopping())
    }

    /// After a call on `worker`, `id`'s: as [`Self::unless_stopping`], and
    /// likewise when the model was removed while the call held its worker,
    /// which the call may have started again on a file about to go.
    pub(crate) async fn unless_gone(
        &self,
        id: &str,
        worker: &Arc<LocalLlama>,
    ) -> Result<(), WireError> {
        self.unless_stopping(worker).await?;
        let current = {
            let workers = self.workers.lock().unwrap_or_else(|p| p.into_inner());
            workers.get(id).is_some_and(|w| Arc::ptr_eq(w, worker))
        };
        if current {
            return Ok(());
        }
        worker.supervisor().stop().await;
        Err(removed(id))
    }
}

/// Lets a model be used again once its removal has ended, done or not.
struct Removing<'a>(&'a Gateway, &'a str);

impl Drop for Removing<'_> {
    fn drop(&mut self) {
        self.0.lock_removing().remove(self.1);
    }
}

/// What a call on a model being removed is answered.
pub(crate) fn removed(id: &str) -> WireError {
    crate::unavailable(format!("{id} was removed"))
}

/// What a `models` call that needs a worker is answered once the engine is
/// stopping.
pub(crate) fn stopping() -> WireError {
    crate::unavailable("the engine is stopping; send this again once it is back")
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
