// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The model gateway (SDK request R2): the `models` interface on local
//! models, through isonomic-inference.
//!
//! The catalogue is the model library's manifest; a model is installed when
//! its file is in the Capsule's model directory at full size. Each model
//! gets its own llama.cpp worker, started on first use and unloaded when
//! idle by the inference supervisor. The engine's memory gate is the only
//! real one: it is checked here before a worker is started, so a refusal
//! carries the gate's own numbers, and asked again by the supervisor at
//! each launch, where the load's memory is reserved until it is ready
//! (`admission`).
//!
//! Remote models are served from the providers the person connected with
//! their own key ([`providers`]); with none connected there is none. One
//! switch turns every remote model off at once ([`remote_switch`]).

mod admission;
mod catalogue;
mod chat_worker;
mod disk;
mod downloads;
pub mod fetch;
mod fit;
pub mod providers;
mod reasons;
pub mod redirects;
mod remote;
mod remote_models;
mod remote_switch;
pub mod remote_usage;
pub mod reply_bounds;
mod service;
mod setup;
pub mod slots;
pub mod test_catalogue;
mod tools;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use isonomic_inference_core::{Capability, ChatMessage, ChatRequest, ReasoningChoice};
use isonomic_llama::{LlamaConfig, LlamaSupervisor, ServerMode};
use isonomic_model_library::{Manifest, ModelEntry};
use isonomic_proto::auth::{authorize_model, Caller};
use isonomic_proto::models::{ModelState, Role, StreamRequest};
use isonomic_proto::{ErrorCode, WireError};
use isonomic_provider::{ChatStream, GatewayError, InferenceProvider, LocalLlama};

pub use catalogue::{Catalogue, SLOW_CHAT_MODEL};
pub use chat_worker::{CHAT_SAMPLING, CHAT_SLOTS, SLOT_CONTEXT};
pub use disk::{DiskSpace, FixedDisk, SystemDisk, DISK_HEADROOM};
pub use isonomic_provider::ReasoningPolicy;
pub(crate) use reasons::cannot_answer_here;
pub use reasons::{answers_under, CANNOT_ANSWER_HERE};
pub use remote_models::REMOTE_CONTEXT;
pub use remote_switch::{remote_models_from, REMOTE_ENDED, REMOTE_MODELS_ENV, REMOTE_OFF};
pub use remote_usage::{UsageBook, UsageKey, UsageTap};

/// No local model runs on less memory than this: 16 GiB.
pub const MEMORY_FLOOR: u64 = 16 << 30;

/// What the gateway knows about the machine, for `models.recommended`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    /// The engine's profile: `low`, `standard` or `high`.
    pub profile: String,
    pub total_memory_bytes: u64,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            profile: "standard".into(),
            total_memory_bytes: MEMORY_FLOOR,
        }
    }
}

/// Adjusts each worker's configuration (tests point it at a fake server).
pub type Configure = Box<dyn Fn(&mut LlamaConfig) + Send + Sync>;

/// Where a model's file is downloaded from: the manifest's own source by
/// default (https only, checksum pinned). Tests serve it from loopback.
pub type Source = Box<dyn Fn(&ModelEntry) -> isonomic_model_library::ModelSpec + Send + Sync>;

/// Told of each model worker when it is made, with its model's id: the
/// engine watches it for problem reports.
pub type OnWorker = Box<dyn Fn(&str, &Arc<LlamaSupervisor>) + Send + Sync>;

pub struct Gateway {
    catalogue: Catalogue,
    on_worker: OnWorker,
    /// Counts the person's turns as they begin, so a background request (a
    /// title) yields to one: see `agents::model`.
    foreground: tokio::sync::watch::Sender<u64>,
    /// Counts the person's stops, so a reply being written drops its
    /// request at once rather than at its next token.
    stops: tokio::sync::watch::Sender<u64>,
    /// When the person last stopped a reply.
    last_stop: Mutex<Option<std::time::Instant>>,
    /// The llama.cpp server program; `None` when the bundle has none.
    server: Option<PathBuf>,
    /// The memory gate, and what it has promised to workers still
    /// starting.
    ledger: Arc<capsule_core::RamLedger>,
    configure: Configure,
    workers: Mutex<HashMap<String, Arc<LocalLlama>>>,
    /// Models `models.remove` is taking away: no worker is made for one
    /// until its file is gone. Changed with `workers` locked.
    removing: Mutex<std::collections::HashSet<String>>,
    downloads: downloads::Downloads,
    machine: Machine,
    /// Below this much memory no local model is offered: [`MEMORY_FLOOR`]
    /// unless a test catalogue lowers it (`test_catalogue`).
    memory_floor: u64,
    source: Source,
    disk: Arc<dyn DiskSpace>,
    stall: fetch::Stall,
    /// How long a worker may sit idle before it is unloaded; `None` in the
    /// outer option keeps the inference supervisor's own default.
    idle_unload: Option<Option<std::time::Duration>>,
    /// The person's remote model providers; `None` serves none.
    providers: Option<Arc<providers::Providers>>,
    /// Whether remote models may be used ([`remote_switch`]).
    remote_on: tokio::sync::watch::Sender<bool>,
    /// Set by `shutdown`, with `workers` locked: no worker is made or
    /// left running after it.
    stopping: std::sync::atomic::AtomicBool,
}

pub(crate) fn unavailable(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::ModelUnavailable, message)
}

/// What the inference layer said, as the wire says it.
pub(crate) fn failure(error: GatewayError) -> WireError {
    match error {
        GatewayError::InsufficientRam { reason } => {
            WireError::new(ErrorCode::InsufficientMemory, reason)
        }
        GatewayError::ModelMissing { .. } | GatewayError::ModelDownloading { .. } => {
            unavailable(format!("the model is not installed: {error}"))
        }
        other => unavailable(other.to_string()),
    }
}

impl Gateway {
    /// Models from `manifest`, files in `models_dir`, workers from `server`.
    /// `slow` picks the smallest installed chat model by default.
    pub fn new(
        manifest: Manifest,
        models_dir: PathBuf,
        server: Option<PathBuf>,
        gate: Arc<dyn capsule_core::RamGate>,
        slow: bool,
    ) -> Self {
        Self {
            catalogue: Catalogue::new(manifest, models_dir, slow),
            on_worker: Box::new(|_, _| {}),
            foreground: tokio::sync::watch::Sender::new(0),
            stops: tokio::sync::watch::Sender::new(0),
            last_stop: Mutex::new(None),
            server,
            ledger: Arc::new(capsule_core::RamLedger::new(gate)),
            configure: Box::new(|_| {}),
            workers: Mutex::new(HashMap::new()),
            removing: Mutex::default(),
            downloads: downloads::Downloads::default(),
            machine: Machine::default(),
            memory_floor: MEMORY_FLOOR,
            source: Box::new(ModelEntry::spec),
            disk: Arc::new(SystemDisk),
            stall: fetch::stall_limit(),
            idle_unload: None,
            providers: None,
            remote_on: remote_switch::new_switch(),
            stopping: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Share the engine's one reservation ledger, in place of a ledger of
    /// this gateway's own over the gate it was made with.
    pub fn with_ledger(mut self, ledger: Arc<capsule_core::RamLedger>) -> Self {
        self.ledger = ledger;
        self
    }

    /// The memory gate's reservations for workers still starting.
    pub fn ledger(&self) -> &Arc<capsule_core::RamLedger> {
        &self.ledger
    }

    pub fn with_source(mut self, source: Source) -> Self {
        self.source = source;
        self
    }

    /// Where the free disk space before a download is read.
    pub fn with_disk(mut self, disk: Arc<dyn DiskSpace>) -> Self {
        self.disk = disk;
        self
    }

    /// How long a model may sit idle before its worker is unloaded: the
    /// profile's `model_idle_unload()` (`None`: never).
    pub fn with_idle_unload(mut self, idle: Option<std::time::Duration>) -> Self {
        self.idle_unload = Some(idle);
        self
    }

    /// When a silent download counts as stalled (tests end it on demand).
    pub fn with_stall(mut self, stall: fetch::Stall) -> Self {
        self.stall = stall;
        self
    }

    /// Whether a request may turn reasoning on here: this machine's own
    /// policy by default. The workers run with it, and a model that always
    /// reasons is not picked, offered or downloaded where it is always off.
    pub fn with_reasoning_policy(mut self, policy: ReasoningPolicy) -> Self {
        self.catalogue.set_reasoning(policy);
        self
    }

    pub fn with_machine(mut self, machine: Machine) -> Self {
        self.machine = machine;
        self
    }

    /// A person's turn has begun: background requests yield to it.
    pub fn foreground_began(&self) {
        self.foreground.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Changes each time a person's turn begins.
    pub fn foreground(&self) -> tokio::sync::watch::Receiver<u64> {
        self.foreground.subscribe()
    }

    /// The person stopped a reply.
    pub fn reply_stopped(&self) {
        *self.last_stop.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
        self.stops.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Shortly after a stop, wait until the model server has ended the
    /// stopped reply, so the next one gets the conversation's slot
    /// ([`slots`]). `None` when no reply was stopped lately, or `model` has
    /// no running worker.
    pub async fn settle_after_stop(&self, model: &str) -> Option<slots::SlotWait> {
        let stopped = *self.last_stop.lock().unwrap_or_else(|p| p.into_inner());
        if stopped?.elapsed() > slots::AFTER_STOP {
            return None;
        }
        let worker = {
            let workers = self.workers.lock().unwrap_or_else(|p| p.into_inner());
            workers.get(model).cloned()
        }?;
        let endpoint = worker.supervisor().endpoint().await?;
        Some(slots::wait_idle(&endpoint, slots::LIMIT).await)
    }

    /// Changes each time the person stops a reply.
    pub fn stops(&self) -> tokio::sync::watch::Receiver<u64> {
        self.stops.subscribe()
    }

    /// Who is told of each new model worker.
    pub fn with_on_worker(mut self, on_worker: OnWorker) -> Self {
        self.on_worker = on_worker;
        self
    }

    pub fn with_configure(mut self, configure: Configure) -> Self {
        self.configure = configure;
        self
    }

    pub fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    /// The model a call runs on: the one it names, or the default for
    /// `capability`. It must be installed and able to do it, and the
    /// caller must be allowed to use it.
    pub fn choose(
        &self,
        caller: Caller<'_>,
        named: Option<&str>,
        capability: Capability,
    ) -> Result<&ModelEntry, WireError> {
        let entry = match named {
            Some(id) => self
                .catalogue
                .get(id)
                .ok_or_else(|| WireError::new(ErrorCode::UnknownModel, format!("no model {id}")))?,
            None => self.catalogue.default_for(capability).ok_or_else(|| {
                let kind = capability.as_str();
                WireError::new(
                    ErrorCode::UnknownModel,
                    format!("no {kind} model is installed"),
                )
            })?,
        };
        let id = entry.meta.id.as_str();
        authorize_model(caller, id, false)?;
        if !self.catalogue.installed(entry) {
            return Err(unavailable(format!("{id} is not installed")));
        }
        if !entry.meta.supports(capability) {
            let kind = capability.as_str();
            let message = format!("{id} cannot do {kind}");
            return Err(WireError::new(ErrorCode::Unsupported, message));
        }
        if !self.answers_here(entry) {
            return Err(cannot_answer_here(id));
        }
        Ok(entry)
    }

    /// The memory gate's answer for loading `entry`, with its numbers.
    fn admit(&self, entry: &ModelEntry) -> Result<(), WireError> {
        if self.state(entry) == ModelState::Ready {
            return Ok(());
        }
        // The same question the worker's own gate asks at launch, where
        // the memory is reserved; asked here first for the caller's sake.
        let size = entry.meta.size_bytes;
        self.ledger
            .check(entry.meta.id.as_str(), size, fit::running_bytes(size))
            .map_err(admission::refusal)
    }

    /// The worker for `entry`, made on first use; it starts on first call.
    fn worker(&self, entry: &ModelEntry, mode: ServerMode) -> Result<Arc<LocalLlama>, WireError> {
        let id = entry.meta.id.as_str().to_string();
        let mut workers = self.workers.lock().unwrap_or_else(|p| p.into_inner());
        // Read with the lock held, as `shutdown` sets it: a worker is in
        // the map before the drain, or is never made.
        if self.is_stopping() {
            return Err(setup::stopping());
        }
        if self.is_removing(&id) {
            return Err(setup::removed(&id));
        }
        if let Some(worker) = workers.get(&id) {
            return Ok(Arc::clone(worker));
        }
        let Some(config) = self.launch_config(entry, mode) else {
            return Err(unavailable("the local model runtime is not installed"));
        };
        let gate = Arc::new(admission::WorkerGate::new(Arc::clone(&self.ledger), &id));
        let supervisor = Arc::new(LlamaSupervisor::new(config, gate.clone()));
        gate.watch(&supervisor);
        (self.on_worker)(&id, &supervisor);
        let worker = LocalLlama::for_model(supervisor, &entry.meta)
            .with_reasoning_policy(self.catalogue.reasoning())
            .with_always_reasons(entry.always_reasons);
        let worker = Arc::new(worker);
        workers.insert(id, Arc::clone(&worker));
        Ok(worker)
    }

    /// Whether `entry` can answer at all on this machine: a model that
    /// always reasons cannot where reasoning is always off.
    pub fn answers_here(&self, entry: &ModelEntry) -> bool {
        self.catalogue.answers(entry)
    }

    /// What `entry`'s worker is launched with in `mode`; `None` without the
    /// bundled server.
    pub fn launch_config(&self, entry: &ModelEntry, mode: ServerMode) -> Option<LlamaConfig> {
        let server = self.server.as_ref()?;
        let mut config = LlamaConfig::new(server.clone(), self.catalogue.path(entry));
        config.mode = mode;
        if let Some(idle) = self.idle_unload {
            config.idle_unload = idle;
        }
        if mode == ServerMode::Chat {
            chat_worker::configure(&mut config, entry, self.catalogue.dir());
        }
        (self.configure)(&mut config);
        Some(config)
    }

    /// How a model is doing: downloading, not installed, or its worker's
    /// state.
    pub fn state(&self, entry: &ModelEntry) -> ModelState {
        if self.downloads.received(entry.meta.id.as_str()).is_some() {
            return ModelState::Downloading;
        }
        if !self.catalogue.installed(entry) {
            return ModelState::NotInstalled;
        }
        let workers = self.workers.lock().unwrap_or_else(|p| p.into_inner());
        let Some(worker) = workers.get(entry.meta.id.as_str()) else {
            return ModelState::Stopped;
        };
        match worker.supervisor().state() {
            // A worker on its way out counts as stopped: the next request
            // starts it again.
            isonomic_llama::ServiceState::Stopped | isonomic_llama::ServiceState::Stopping => {
                ModelState::Stopped
            }
            isonomic_llama::ServiceState::Starting => ModelState::Starting,
            isonomic_llama::ServiceState::Healthy => ModelState::Ready,
            isonomic_llama::ServiceState::Degraded => ModelState::Degraded,
        }
    }

    /// Open a chat stream: choose, check memory, start the worker if need
    /// be, send the request. The model's id comes back with the stream. A
    /// remote model's usage is counted to the caller's app.
    pub async fn chat(
        &self,
        caller: Caller<'_>,
        request: StreamRequest,
    ) -> Result<(String, ChatStream), WireError> {
        let key = Some(UsageKey::of(caller));
        let (id, stream, _) = self.chat_metered(caller, request, key).await?;
        Ok((id, stream))
    }

    /// [`Gateway::chat`], with the remote usage counted to `key` (to none
    /// for `None`) and handed back as it is read.
    pub async fn chat_metered(
        &self,
        caller: Caller<'_>,
        request: StreamRequest,
        key: Option<UsageKey>,
    ) -> Result<(String, ChatStream, UsageTap), WireError> {
        let tap = UsageTap::default();
        if let Some(model) = request.model.clone() {
            let meter = (key, tap.clone());
            if let Some(opened) = self
                .remote_chat(caller, &model, request.clone(), meter)
                .await
            {
                return opened.map(|(id, stream)| (id, reply_bounds::bounded(stream), tap));
            }
        }
        let entry = self.choose(caller, request.model.as_deref(), Capability::Chat)?;
        self.admit(entry)?;
        let worker = self.worker(entry, ServerMode::Chat)?;
        let id = entry.meta.id.as_str().to_string();
        let chat = chat_request(id.clone(), request)?;
        let stream = worker.chat(chat).await;
        self.unless_gone(&id, &worker).await?;
        Ok((id, reply_bounds::bounded(stream.map_err(failure)?), tap))
    }

    /// Embed every input, in order.
    pub async fn embed(
        &self,
        caller: Caller<'_>,
        named: Option<&str>,
        input: Vec<String>,
    ) -> Result<(String, Vec<Vec<f32>>), WireError> {
        if let Some(model) = named {
            self.local_only(caller, model, "it does not make embeddings")?;
        }
        let entry = self.choose(caller, named, Capability::Embeddings)?;
        self.admit(entry)?;
        let worker = self.worker(entry, ServerMode::Embedding)?;
        let id = entry.meta.id.as_str().to_string();
        let request = isonomic_inference_core::EmbedRequest {
            model: Some(id.clone()),
            input,
        };
        let embeddings = worker.embeddings(request).await;
        self.unless_gone(&id, &worker).await?;
        Ok((id, embeddings.map_err(failure)?.vectors))
    }
}

/// A stream request as the inference layer takes it, for the model `id`.
pub(crate) fn chat_request(id: String, request: StreamRequest) -> Result<ChatRequest, WireError> {
    Ok(ChatRequest {
        model: Some(id),
        messages: request.messages.into_iter().map(message).collect(),
        temperature: request.temperature,
        max_tokens: request.max_tokens,
        reasoning: request.reasoning.map(|on| match on {
            true => ReasoningChoice::On,
            false => ReasoningChoice::Off,
        }),
        tools: tools::offered(request.tools)?,
        ..ChatRequest::default()
    })
}

fn message(m: isonomic_proto::models::Message) -> ChatMessage {
    let role = match m.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    ChatMessage {
        role: role.to_string(),
        content: m.content,
        tool_calls: m.tool_calls.into_iter().map(tools::call).collect(),
        tool_call_id: m.tool_call_id,
    }
}
