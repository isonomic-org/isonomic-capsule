// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The seam to the model gateway: the broker checks the token and the
//! capability, then hands every `models` call here. The gateway lives in
//! its own crate, which depends on this one.

use isonomic_proto::{Call, ErrorCode, Manifest, Reply, WireError};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::agents::BoxFuture;

/// Starts a model stream's forwarding task, given its subscription id, the
/// outbox, and a signal that fires on `models.cancel`. The task ends the
/// stream with exactly one chunk that has `stop`.
pub type StreamStarter =
    Box<dyn FnOnce(u64, crate::Outbox, oneshot::Receiver<()>) -> JoinHandle<()> + Send>;

pub enum ModelsAnswer {
    Reply(Reply),
    /// `models.stream`: reply `stream { subscription, model }`, then start.
    Stream {
        model: String,
        start: StreamStarter,
    },
    /// `models.download`: reply `downloading { subscription, model,
    /// total_bytes }`, then forward `download_progress` events.
    Download {
        model: String,
        total_bytes: Option<u64>,
        start: crate::agents::Starter,
    },
}

pub trait Models: Send + Sync + 'static {
    /// Answer one models call for `manifest`'s app (`None` is the shell).
    /// `proto::auth::authorize` has already run; `models.cancel` is the
    /// broker's own.
    fn answer<'a>(
        &'a self,
        manifest: Option<&'a Manifest>,
        call: Call,
    ) -> BoxFuture<'a, Result<ModelsAnswer, WireError>>;

    /// "Only this device": whether remote models (and the account's
    /// network side) may be used, and each later turn of it. The shell's
    /// status subscription announces each turn as `remote_state`. `None`
    /// when there is no switch.
    fn remote_state(&self) -> Option<tokio::sync::watch::Receiver<bool>> {
        None
    }
}

/// No gateway: every call is answered `unknown_method`.
pub struct NoModels;

impl Models for NoModels {
    fn answer<'a>(
        &'a self,
        _: Option<&'a Manifest>,
        call: Call,
    ) -> BoxFuture<'a, Result<ModelsAnswer, WireError>> {
        let method = call.method();
        Box::pin(async move {
            match call {
                // No models: the catalogue is empty and none can be removed.
                Call::ModelsCatalogue(_) => Ok(ModelsAnswer::Reply(Reply::Catalogue(Vec::new()))),
                Call::ModelsRemove(r) => Err(WireError::new(
                    ErrorCode::UnknownModel,
                    format!("no model {}", r.id),
                )),
                // No providers either: none is listed and none can be removed.
                Call::ModelsProviders(_) => Ok(ModelsAnswer::Reply(Reply::Providers(Vec::new()))),
                Call::ModelsProviderRemove(r) => Err(WireError::new(
                    ErrorCode::ProviderNotFound,
                    format!("no provider {}", r.id),
                )),
                _ => Err(WireError::new(
                    ErrorCode::UnknownMethod,
                    format!("this engine does not serve {method} yet"),
                )),
            }
        })
    }
}
