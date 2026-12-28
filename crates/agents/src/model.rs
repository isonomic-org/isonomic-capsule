// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The harness host's `ModelClient` over the engine's model gateway, so an
//! agent session's turns run on the same local models as `models.stream`.
//!
//! The preset names a model as `local:default` (the user's default chat
//! model), `local:smallest` (the smallest installed one, for titles) or
//! `local:<id>`. The host runs as the engine, so the shell's access applies;
//! an app reaches the host only through its own sessions. Whether a
//! session's app may use a remote model is checked before each turn
//! begins ([`crate::turn_model`]), not here: a model request does not say
//! whose it is.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use gateway::Gateway;
use harness_core::future::BoxStream;
use harness_core::{ErrorInfo, Usage};
use harness_host::{CancelToken, ModelCaps, ModelClient};
use harness_log::{ModelEvent, ModelRequest, ModelStop};
use isonomic_inference_core::Capability;
use isonomic_model_library::ModelEntry;
use isonomic_proto::auth::Caller;
use tokio::sync::mpsc;

use crate::model_events::{send, Events};
use crate::tool_calls::{too_large, ToolCalls};

pub struct GatewayModel {
    gateway: Arc<Gateway>,
    /// How long a title waits after its turn before it is sent; `None`
    /// sends it at once and never yields (the hermetic tests' default).
    title_quiet: Option<Duration>,
    /// When the last reply was stopped, so the next one finds its slot.
    settle: Arc<crate::settle::Settle>,
    /// The gateway's count of the person's turns when the last reply
    /// began. A title that finds a later count yields at once: the person's
    /// next turn began before the title even started waiting.
    replied: Arc<AtomicU64>,
}

/// Whether `req` is the harness's title step. Its request carries no
/// purpose, and the model it names depends on the profile (the reply's own
/// model on the standard and high profiles), so a title is told apart by
/// the harness's own title instruction, which is its system prompt.
pub fn is_title(req: &ModelRequest) -> bool {
    req.system.trim() == harness_log::history::TITLE_PROMPT
}
/// The engine's quiet period before a title: a quick follow-up never meets
/// one.
pub const TITLE_QUIET: Duration = Duration::from_secs(2);
/// The error a title that yielded ends with. The harness then gives the
/// chat its quick title from the first prompt and runs the person's turn.
pub const YIELDED: &str = "title.yielded";

impl GatewayModel {
    pub fn new(gateway: Arc<Gateway>) -> Self {
        Self {
            gateway,
            title_quiet: None,
            settle: Arc::default(),
            replied: Arc::default(),
        }
    }

    /// Measure the time since a stopped reply on `clock` (the system's
    /// monotonic clock unless set).
    pub fn with_settle_clock(mut self, clock: Arc<dyn capsule_core::Clock>) -> Self {
        self.settle = Arc::new(crate::settle::Settle::with_clock(clock));
        self
    }

    /// Titles yield to the person: each waits `quiet` after its turn, and
    /// a turn that begins meanwhile, or while the title is being written,
    /// ends it at once, its model request dropped so the server stops it.
    pub fn with_title_quiet(mut self, quiet: Duration) -> Self {
        self.title_quiet = Some(quiet);
        self
    }

    /// The catalogue id a model name stands for. An alias with no installed
    /// model answers `Ok(None)` (the gateway then says none is installed);
    /// a name the catalogue does not know, which a person may have picked,
    /// is an error rather than a silent fall back to another model.
    fn resolve(&self, model: &str) -> Result<Option<String>, String> {
        let catalogue = self.gateway.catalogue();
        let id = |e: &ModelEntry| e.meta.id.as_str().to_string();
        let model = model.trim();
        // A connected provider's model, by its own id; `local:` never
        // names one.
        if self.gateway.remote_info(model).is_some() {
            return Ok(Some(model.to_string()));
        }
        match model.strip_prefix("local:").unwrap_or(model) {
            "default" => Ok(catalogue.default_for(Capability::Chat).map(id)),
            "smallest" => Ok(catalogue.smallest(Capability::Chat).map(id)),
            name => catalogue
                .get(name)
                .map(|e| Some(id(e)))
                .ok_or_else(|| name.to_string()),
        }
    }
}

/// Shortly after a stop, wait until the model server has ended the stopped
/// reply, so this one gets the conversation's slot; without a slot list,
/// wait about one token gap instead ([`crate::settle`]).
async fn after_stop(gateway: &Gateway, model: Option<&str>, settle: &crate::settle::Settle) {
    use gateway::slots::SlotWait;
    let Some(model) = model else { return };
    match gateway.settle_after_stop(model).await {
        None => {}
        Some(SlotWait::Idle(waited)) => capsule_core::log::line(&format!(
            "reply: the model server's slots were free after {} ms",
            waited.as_millis()
        )),
        Some(SlotWait::StillBusy) => capsule_core::log::line(&format!(
            "reply: a slot was still working after {} ms; sending anyway",
            gateway::slots::LIMIT.as_millis()
        )),
        Some(SlotWait::Unavailable(why)) => {
            capsule_core::log::line(&format!("reply: no slot list ({why}); waiting a token gap"));
            settle.settle().await;
        }
    }
}

fn yielded() -> ErrorInfo {
    ErrorInfo::new(YIELDED, "the title gave way to the person's next prompt")
}

fn error(message: impl Into<String>) -> ErrorInfo {
    ErrorInfo::new("model_unavailable", message)
}

/// The model server failed while it was writing a reply. What was written
/// is not a reply, and the server may well answer the next request, so the
/// host tries the step again.
fn interrupted(message: impl Into<String>) -> ErrorInfo {
    ErrorInfo::transient("model_unavailable", message)
}

/// The reply stopped coming before the model server said it had finished:
/// what arrived is cut short. Never a complete reply; the host tries the
/// step again. The code is the one the host gives a stream that ends
/// without its last event.
fn cut_short() -> ErrorInfo {
    ErrorInfo::transient("model.ended", "The model stream ended early.")
}

impl ModelClient for GatewayModel {
    fn caps(&self, model: &str) -> ModelCaps {
        if let Some(remote) = self.gateway.remote_info(model.trim()) {
            return ModelCaps {
                // Providers differ on continuing a final assistant message,
                // and some refuse it: the harness is told it cannot.
                prefill: false,
                reasoning: true,
                tools: true,
                context_tokens: u64::from(remote.context_length.unwrap_or(gateway::REMOTE_CONTEXT)),
                // Not measured with the model's tokenizer: the harness's estimate.
                tokens_per_kchar: None,
            };
        }
        // What one conversation can hold: the model's own window, cut to
        // the chat worker's slot. Compaction works from this number.
        let context = self
            .resolve(model)
            .ok()
            .flatten()
            .and_then(|id| self.gateway.catalogue().get(&id).cloned())
            .and_then(|e| e.meta.context_length)
            .unwrap_or(gateway::SLOT_CONTEXT)
            .min(gateway::SLOT_CONTEXT);
        ModelCaps {
            // The llama.cpp server continues a final assistant message (its
            // assistant prefill), which is how the harness asks to continue.
            prefill: true,
            reasoning: true,
            // Tools reach the local model server, which calls them back.
            tools: true,
            context_tokens: u64::from(context),
            // Not measured with the model's tokenizer: the harness's estimate.
            tokens_per_kchar: None,
        }
    }

    fn stream(
        &self,
        req: ModelRequest,
        cancel: CancelToken,
    ) -> BoxStream<'static, Result<ModelEvent, ErrorInfo>> {
        let gateway = Arc::clone(&self.gateway);
        let settle = Arc::clone(&self.settle);
        let (tx, rx) = mpsc::channel(64);
        let model = match self.resolve(&req.model) {
            Ok(model) => model,
            Err(name) => {
                // The turn fails with a reason a person can read.
                let message = format!("The model {name} is not available on this computer.");
                let _ = tx.try_send(Err(ErrorInfo::new("unknown_model", message)));
                return Box::pin(Events(rx));
            }
        };
        // Memory never goes to a remote provider: refused before anything
        // is sent.
        if let Some(refused) = crate::privacy::refusal(&gateway, model.as_deref(), &req) {
            capsule_core::log::line("reply: memory kept from a remote model");
            let _ = tx.try_send(Err(refused));
            return Box::pin(Events(rx));
        }
        let model_id = model.clone();
        let mut request = crate::model_request::request(model, &req);
        let titling = is_title(&req);
        // A model that always reasons cannot answer with reasoning off: its
        // title asks with no choice, and the title is cleaned of thinking.
        let reasons = (model_id.as_deref()).and_then(|id| self.gateway.catalogue().get(id));
        if titling && reasons.is_some_and(|e| e.always_reasons) {
            request.reasoning = None;
        }
        let quiet = self.title_quiet.filter(|_| titling);
        let replied = Arc::clone(&self.replied);
        tokio::spawn(async move {
            // A title waits for quiet, and yields to the person's next turn.
            let mut person = gateway.foreground();
            let turns = *person.borrow_and_update();
            if !titling {
                replied.store(turns, Ordering::SeqCst);
            } else if quiet.is_some() && turns != replied.load(Ordering::SeqCst) {
                // The person's next prompt came between the reply and this
                // title: `changed` below would never see it.
                capsule_core::log::line("title: yielded before it was sent");
                let _ = send(&tx, &cancel, Err(yielded())).await;
                return;
            }
            let mut stops = gateway.stops();
            stops.borrow_and_update();
            if let Some(quiet) = quiet {
                let waiting = format!("title: waiting {} ms for quiet", quiet.as_millis());
                capsule_core::log::line(&waiting);
                tokio::select! {
                    _ = tokio::time::sleep(quiet) => {}
                    _ = cancel.cancelled() => return,
                    _ = tx.closed() => return,
                    _ = person.changed() => {
                        capsule_core::log::line("title: yielded before it was sent");
                        let _ = send(&tx, &cancel, Err(yielded())).await;
                        return;
                    }
                }
                if cancel.is_cancelled() {
                    return;
                }
                capsule_core::log::line("title: sent");
            } else {
                // A reply right after a stop waits for the stopped reply's
                // slot, which holds the conversation, to be freed.
                tokio::select! {
                    _ = after_stop(&gateway, model_id.as_deref(), &settle) => {}
                    _ = cancel.cancelled() => return,
                    _ = tx.closed() => return,
                }
            }
            let opened = tokio::select! {
                // A session's usage is kept in its own log, by its app.
                opened = gateway.chat_metered(Caller::Shell, request, None) => opened,
                // Dropping the request frees its place on the server.
                _ = cancel.cancelled() => return,
                _ = tx.closed() => return,
                _ = person.changed(), if quiet.is_some() => {
                    capsule_core::log::line("title: yielded while the server opened it");
                    let _ = send(&tx, &cancel, Err(yielded())).await;
                    return;
                }
            };
            let (mut stream, tap) = match opened {
                Ok((_, stream, tap)) => (stream, tap),
                Err(e) => {
                    let _ = send(&tx, &cancel, Err(error(e.message))).await;
                    return;
                }
            };
            let mut stop = ModelStop::End;
            let mut title = String::new();
            // Whether the server gave the reply a finish reason: without
            // one, the end of the stream is not the end of the reply.
            let mut finished = false;
            let mut calls = ToolCalls::default();
            // A local server streams about one token per chunk and reports
            // no usage through the provider, so chunks stand in for tokens.
            let mut chunks: u64 = 0;
            // How far apart the last two chunks came, for `settle`.
            let (mut last, mut gap): (Option<Instant>, Option<Duration>) = (None, None);
            loop {
                let item = tokio::select! {
                    item = stream.next() => item,
                    // Stopped, or the host let go of the reply (a shutdown,
                    // a purge, a hang): its request is dropped now, so the
                    // server's slot is freed even if no chunk would be sent.
                    _ = cancel.cancelled() => {
                        settle.stopped(gap);
                        return;
                    }
                    _ = tx.closed() => {
                        settle.stopped(gap);
                        return;
                    }
                    // The person stopped a reply: if it is this one, drop
                    // its request now, not at its next token.
                    _ = stops.changed() => {
                        if cancel.is_cancelled() {
                            settle.stopped(gap);
                            return;
                        }
                        continue;
                    }
                    // Dropping the stream drops the request: the model
                    // server stops writing the title.
                    _ = person.changed(), if quiet.is_some() => {
                        capsule_core::log::line("title: yielded while it was being written");
                        let _ = send(&tx, &cancel, Err(yielded())).await;
                        return;
                    }
                };
                let Some(item) = item else { break };
                let now = Instant::now();
                gap = last.map(|l| now - l).or(gap);
                last = Some(now);
                if cancel.is_cancelled() {
                    settle.stopped(gap);
                    return;
                }
                let chunk = match item {
                    Ok(chunk) => chunk,
                    Err(e) if gateway::reply_bounds::is_over(&e) => {
                        let _ = send(&tx, &cancel, Err(too_large(e.to_string()))).await;
                        return;
                    }
                    Err(e) => {
                        let _ = send(&tx, &cancel, Err(interrupted(e.to_string()))).await;
                        return;
                    }
                };
                let reasoned = chunk.reasoning.as_ref().is_some_and(|r| !r.is_empty());
                if !chunk.delta.is_empty() || reasoned {
                    chunks += 1;
                }
                if titling {
                    // A title is cleaned whole before it is sent.
                    title.push_str(&chunk.delta);
                } else {
                    if let Some(reasoning) = chunk.reasoning.filter(|r| !r.is_empty()) {
                        if !send(&tx, &cancel, Ok(ModelEvent::Reasoning(reasoning))).await {
                            settle.stopped(gap);
                            return;
                        }
                    }
                    if !chunk.delta.is_empty()
                        && !send(&tx, &cancel, Ok(ModelEvent::Text(chunk.delta))).await
                    {
                        settle.stopped(gap);
                        return;
                    }
                }
                for delta in chunk.tool_calls {
                    if let Err(over) = calls.push(delta) {
                        let _ = send(&tx, &cancel, Err(too_large(over.to_string()))).await;
                        return;
                    }
                }
                match chunk.finish_reason.as_deref() {
                    Some("length") => stop = ModelStop::MaxTokens,
                    Some("tool_calls") => stop = ModelStop::ToolUse,
                    _ => {}
                }
                finished |= chunk.finish_reason.is_some();
            }
            if !finished {
                capsule_core::log::line("reply: the model stream ended with no finish reason");
                let _ = send(&tx, &cancel, Err(cut_short())).await;
                return;
            }
            if !calls.is_empty() {
                stop = ModelStop::ToolUse;
            }
            for (tool, input) in calls.finish() {
                if !send(&tx, &cancel, Ok(ModelEvent::ToolCall { tool, input })).await {
                    return;
                }
            }
            let title = crate::title_text::clean(&title);
            if !title.is_empty() && !send(&tx, &cancel, Ok(ModelEvent::Text(title))).await {
                return;
            }
            // A remote provider's own figures, when it gave them.
            let usage = match tap.spent() {
                Some(s) => Usage {
                    input_tokens: s.input_tokens,
                    output_tokens: s.output_tokens,
                    reasoning_tokens: s.reasoning_tokens,
                    cached_tokens: s.cached_input_tokens,
                    cost_micros: None,
                },
                None => Usage {
                    output_tokens: chunks,
                    ..Usage::default()
                },
            };
            let _ = send(&tx, &cancel, Ok(ModelEvent::Done { stop, usage })).await;
        });
        Box::pin(Events(rx))
    }
}

#[cfg(test)]
mod caps_tests {
    use super::*;
    use std::sync::Arc;

    struct Open;
    impl capsule_core::RamGate for Open {
        fn admit(&self, _: u64) -> Result<(), capsule_core::RamDenial> {
            Ok(())
        }
    }

    fn model(context: u32) -> (tempfile::TempDir, GatewayModel) {
        let entry = |id: &str, ctx: u32| {
            let hash = test_support::fake_sha256(id);
            format!(
                r#"{{"id":"{id}","name":"{id}","file_name":"{id}.gguf","source_url":"https://example.invalid/{id}","sha256":"{hash}","size_bytes":1,"context_length":{ctx},"capabilities":["chat"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}}}"#
            )
        };
        let json = format!(
            r#"{{"default_chat":"big","models":[{},{}]}}"#,
            entry("big", 262144),
            entry("small", context)
        );
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::write(dir.join("big.gguf"), [0]).unwrap();
        std::fs::write(dir.join("small.gguf"), [0]).unwrap();
        let manifest = isonomic_model_library::Manifest::from_json(&json).unwrap();
        let gateway = gateway::Gateway::new(manifest, dir, None, Arc::new(Open), false);
        (tmp, GatewayModel::new(Arc::new(gateway)))
    }

    #[test]
    fn a_models_context_is_cut_to_the_workers_slot() {
        let (_dir, m) = model(2048);
        assert_eq!(m.caps("local:default").context_tokens, 8192);
        assert_eq!(m.caps("big").context_tokens, 8192);
        assert_eq!(m.caps("local:small").context_tokens, 2048);
        assert_eq!(m.caps("nope").context_tokens, 8192);
    }
}
