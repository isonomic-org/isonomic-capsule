// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The model setup: `models.catalogue` lists every local model with a
//! label for this machine, and `models.remove` uninstalls one.

use std::sync::atomic::Ordering;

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
        MachineFit::new(&self.machine, self.catalogue().slow(), slow_limit)
    }

    /// `models.catalogue`: every chat and embedding model in the manifest,
    /// installed or not, each with its state and its label for this
    /// machine. The manifest is the only source of local models, so an
    /// installed model is always one of its entries.
    pub fn catalogue_entries(&self) -> Vec<CatalogueEntry> {
        let machine = self.machine_fit();
        let recommended = self.recommended_id();
        self.catalogue()
            .entries()
            .iter()
            .filter(|e| {
                e.meta.supports(Capability::Chat) || e.meta.supports(Capability::Embeddings)
            })
            // A model that could not answer on this machine is not offered.
            .filter(|e| crate::Gateway::answers_here(e))
            .map(|e| {
                let id = e.meta.id.as_str();
                let chat = e.meta.supports(Capability::Chat);
                let (fits, reason) = fit(&machine, e.meta.size_bytes, chat, e.min_ram_gb);
                let marked = recommended.as_deref() == Some(id);
                CatalogueEntry {
                    detail: crate::catalogue::detail(e, self.state(e), marked),
                    about: e.about.clone(),
                    publisher: e.publisher.clone(),
                    fits,
                    fit_reason: Some(reason),
                }
            })
            .collect()
    }

    /// `models.remove`: delete an installed model's file. A model whose
    /// worker runs is unloaded first; a chat that needs it again gets
    /// `model_unavailable` until it is downloaded again.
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
            let message = format!("{id} is not installed");
            return Err(WireError::new(ErrorCode::NotInstalled, message));
        }
        let worker = self
            .workers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id);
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

    /// Stop every model worker, for the engine's shutdown: each gets its
    /// stop signal and its grace, as when a model is removed. From here on
    /// the gateway starts none: a `models` call on a connection that is
    /// still open is answered `model_unavailable`.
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
}

/// What a `models` call that needs a worker is answered once the engine is
/// stopping.
pub(crate) fn stopping() -> WireError {
    crate::unavailable("the engine is stopping; send this again once it is back")
}

#[cfg(test)]
mod answers_tests {
    use isonomic_model_library::Manifest;
    use isonomic_provider::ReasoningPolicy;

    #[test]
    fn a_model_that_always_reasons_answers_only_where_reasoning_may_be_on() {
        let manifest = Manifest::builtin();
        let mut entry = manifest.entries()[0].clone();
        entry.always_reasons = false;
        assert!(crate::answers_under(&entry, ReasoningPolicy::AlwaysOff));
        assert!(crate::answers_under(&entry, ReasoningPolicy::PerRequest));
        entry.always_reasons = true;
        assert!(!crate::answers_under(&entry, ReasoningPolicy::AlwaysOff));
        assert!(crate::answers_under(&entry, ReasoningPolicy::PerRequest));
    }
}
