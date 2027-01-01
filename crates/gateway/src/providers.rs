// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The remote model providers the person connected with their own key.
//!
//! - **The list** is `providers.json` in the engine's own folder: each
//!   provider's id, name, format and address, and the models it listed
//!   last, and whether the person turned remote models on or off. Written
//!   whole to a temporary file, flushed and renamed into place.
//! - **The keys** are in a [`Vault`] (the computer's key store). The
//!   file keeps each provider's [`KeyHandle`] (`provider:<id>`), and the
//!   key is read by that handle for every request ([`crate::provider_keys`]).
//!   A key is never written to the file, a log, a reply or an event. A key
//!   the vault would not delete is kept as an orphaned handle and deleted
//!   again later.
//! - **A provider's models** have the id `<provider id>/<its own id>`.
//! - **What they used** is in `remote-usage.json` beside the list
//!   ([`crate::remote_usage`]).

mod edit;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use isonomic_proto::providers::{AddProvider, ModelProvider, ProviderFormat, ProviderState};
use isonomic_proto::{ErrorCode, ModelInfo, WireError};
use serde::{Deserialize, Serialize};

use crate::provider_keys::{KeyHandle, Keys};
use crate::provider_rules::{address, invalid, numbered, slug};
use crate::remote::{Listed, Refusal, Remote};
use crate::remote_usage::UsageBook;

use vault::Vault;

pub use edit::ProviderEdit;

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    format: ProviderFormat,
    url: String,
    /// Where its key is; a record from before handles has none, and gets
    /// its id's.
    #[serde(default)]
    secret: Option<KeyHandle>,
    #[serde(default)]
    models: Vec<Listed>,
}

impl Record {
    fn handle(&self) -> KeyHandle {
        self.secret
            .clone()
            .unwrap_or_else(|| KeyHandle::of(&self.id))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    version: u32,
    providers: Vec<Record>,
    /// Handles whose key could not be deleted yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    orphaned: Vec<KeyHandle>,
    /// The person's choice for every remote model; none until they choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote: Option<bool>,
}

struct Held {
    record: Record,
    /// This address and key, by a number no other has had: what a listing
    /// brings is dropped when the provider was edited, or removed and
    /// connected again, meanwhile.
    serial: u64,
    /// Why its models could not be listed when last tried.
    error: Option<String>,
    /// The one HTTP client every call to it goes through.
    http: reqwest::Client,
}

/// The next [`Held::serial`].
fn serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Held {
    fn shown(&self) -> ModelProvider {
        ModelProvider {
            id: self.record.id.clone(),
            name: self.record.name.clone(),
            key: self.record.key.clone(),
            format: self.record.format,
            url: self.record.url.clone(),
            state: match self.error {
                None => ProviderState::Ready,
                Some(_) => ProviderState::Failed,
            },
            error: self.error.clone(),
            models: self.record.models.len() as u32,
        }
    }
}

/// A remote model, found by its id.
pub(crate) struct Found {
    pub(crate) info: ModelInfo,
    pub(crate) remote: Remote,
    /// The provider's own id for the model.
    pub(crate) upstream: String,
    /// How long a reply's finish waits for the usage that follows it, in a
    /// format that sends it after; `None` in one that sends it before.
    pub(crate) hold: Option<std::time::Duration>,
}

pub struct Providers {
    path: PathBuf,
    keys: Keys,
    held: Mutex<Vec<Held>>,
    /// The person's choice for every remote model, as kept. Changed with
    /// `held` locked.
    remote: Mutex<Option<bool>>,
    /// Held by an edit from its start to its end: one at a time.
    editing: tokio::sync::Mutex<()>,
    /// How long a provider may go quiet before a call to it ends.
    quiet: std::time::Duration,
    /// How long a finish waits for the usage after it ([`crate::remote_hold`]).
    hold: std::time::Duration,
    /// What their models used, kept beside the list.
    usage: Arc<UsageBook>,
}

const NO_MODELS: &str = "The provider lists no models for this key.";
const KEY_GONE: &str = "Its key is not in this computer's key store. Connect it again.";
const KEY_NOT_KEPT: &str = "The key could not be kept in this computer's key store.";

fn refused(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::ProviderRefused, message)
}

/// The answer for a provider that is not connected.
fn not_found() -> WireError {
    WireError::new(ErrorCode::ProviderNotFound, "No such provider.")
}

fn info(provider: &str, model: &Listed) -> ModelInfo {
    ModelInfo {
        id: format!("{provider}/{}", model.id),
        name: model.name.clone(),
        context_length: model.context_length,
        capabilities: vec!["chat".to_string()],
        remote: true,
        recommended: false,
    }
}

impl Providers {
    /// The providers kept in `dir`, their keys in `keys`.
    pub fn open(dir: &Path, keys: Arc<dyn Vault>) -> Result<Self, String> {
        let path = dir.join("providers.json");
        let unreadable = |e: String| format!("the providers file could not be read: {e}");
        let file = match std::fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice::<File>(&bytes).map_err(|e| unreadable(e.to_string()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => File::default(),
            Err(e) => return Err(unreadable(e.to_string())),
        };
        let (records, orphaned, remote) = (file.providers, file.orphaned, file.remote);
        // The file is not trusted: a record whose address the rule would
        // refuse today is left out, so an edited file cannot send a key
        // anywhere a person could not have typed.
        let held = records
            .into_iter()
            .filter(|record| {
                // A record's key is its own id's: a handle naming another
                // secret would send that secret to the provider.
                let kept = address(&record.url).is_ok_and(|url| url == record.url)
                    && slug(&record.id) == record.id
                    && record.handle() == KeyHandle::of(&record.id);
                if !kept {
                    let line =
                        format!("providers: left out {}: its record is not valid", record.id);
                    capsule_core::log::line(&line);
                }
                kept
            })
            .map(|mut record| {
                record.secret = Some(record.handle());
                Held {
                    http: Remote::client(&record.url, crate::remote::QUIET),
                    record,
                    serial: serial(),
                    error: None,
                }
            })
            .collect::<Vec<Held>>();
        // A handle a kept provider still uses is never to delete: an
        // edited file cannot get a live key deleted at the next start.
        let mut orphaned = orphaned;
        orphaned.retain(|h| !held.iter().any(|kept| kept.record.handle() == *h));
        Ok(Self {
            path,
            keys: Keys::new(keys, orphaned),
            held: Mutex::new(held),
            remote: Mutex::new(remote),
            editing: tokio::sync::Mutex::default(),
            quiet: crate::remote::QUIET,
            hold: crate::remote_hold::HOLD,
            usage: Arc::new(UsageBook::open(dir)),
        })
    }

    /// End a call when its provider goes quiet for `quiet`, not the
    /// engine's two minutes: for tests of that limit.
    pub fn with_quiet(mut self, quiet: std::time::Duration) -> Self {
        self.quiet = quiet;
        for held in self.held.get_mut().unwrap_or_else(|p| p.into_inner()) {
            held.http = Remote::client(&held.record.url, quiet);
        }
        self
    }

    /// What the providers' models used, per app, project and model.
    pub fn usage(&self) -> &Arc<UsageBook> {
        &self.usage
    }

    /// Hold a reply's finish for the usage after it for `hold`, not the
    /// engine's two seconds.
    pub fn with_hold(mut self, hold: std::time::Duration) -> Self {
        self.hold = hold;
        self
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Vec<Held>> {
        self.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, held: &[Held]) -> Result<(), String> {
        let file = File {
            version: 1,
            providers: held.iter().map(|h| h.record.clone()).collect(),
            orphaned: self.keys.orphaned(),
            remote: self.kept_remote(),
        };
        crate::usage_book::save(&self.path, &file).map_err(|e| e.to_string())
    }

    /// Whether the person turned remote models on or off; `None` while
    /// they never have.
    pub fn kept_remote(&self) -> Option<bool> {
        *self.remote.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Keep the person's choice for every remote model, then `follow` it.
    /// One that could not be saved is not followed.
    pub(crate) fn keep_remote(&self, on: bool, follow: impl FnOnce()) -> Result<(), String> {
        // Held to the end, so what is kept and what is followed agree.
        let held = self.held();
        let set = |choice| {
            let mut remote = self.remote.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::replace(&mut *remote, choice)
        };
        let before = set(Some(on));
        if let Err(e) = self.save(&held) {
            set(before);
            return Err(e);
        }
        follow();
        Ok(())
    }

    pub fn list(&self) -> Vec<ModelProvider> {
        self.held().iter().map(Held::shown).collect()
    }

    /// Every connected provider's models.
    pub fn models(&self) -> Vec<ModelInfo> {
        let held = self.held();
        let models = held.iter().flat_map(|h| {
            let id = h.record.id.as_str();
            h.record.models.iter().map(move |m| info(id, m))
        });
        models.collect()
    }

    /// The remote model `model`, with the client that calls it. `None` for
    /// an id that is not a connected provider's model, or one whose key is
    /// gone from the key store.
    pub(crate) fn find(&self, model: &str) -> Option<Found> {
        let (provider, upstream) = model.split_once('/')?;
        // The key is read by its handle now, for this request alone, with
        // the list held: an edit changes the address and the key together.
        let (record, listed, http, key) = {
            let held = self.held();
            let found = held.iter().find(|h| h.record.id == provider)?;
            let listed = found
                .record
                .models
                .iter()
                .find(|m| m.id == upstream)?
                .clone();
            let key = self.keys.resolve(&found.record.handle())?;
            (found.record.clone(), listed, found.http.clone(), key)
        };
        let remote = Remote::on(record.format, &record.url, key, http);
        Some(Found {
            info: info(provider, &listed),
            hold: remote.usage_after_finish().then_some(self.hold),
            remote,
            upstream: listed.id,
        })
    }

    /// Whether `model` is a connected provider's model, and its listing.
    pub fn info(&self, model: &str) -> Option<ModelInfo> {
        let (provider, upstream) = model.split_once('/')?;
        let held = self.held();
        let record = &held.iter().find(|h| h.record.id == provider)?.record;
        let listed = record.models.iter().find(|m| m.id == upstream)?;
        Some(info(provider, listed))
    }

    /// Connect a provider: check the key by listing its models, keep the
    /// key, then the record. Nothing is kept when any step fails.
    pub async fn add(&self, request: AddProvider) -> Result<ModelProvider, WireError> {
        if request.name.trim().is_empty() {
            return Err(invalid("name", "must not be empty"));
        }
        if !matches!(
            request.format,
            ProviderFormat::Chat | ProviderFormat::Messages
        ) {
            return Err(invalid("format", "must be chat or messages"));
        }
        let url = address(&request.url)?;
        let key = request.secret.reveal().trim().to_string();
        if key.is_empty() {
            return Err(invalid("secret", "must not be empty"));
        }
        self.retry_orphans();
        let http = Remote::client(&url, self.quiet);
        let remote = Remote::on(request.format, &url, key.clone(), http);
        let models = remote.models().await.map_err(|Refusal(why)| refused(why))?;
        if models.is_empty() {
            return Err(refused(NO_MODELS));
        }
        let mut held = self.held();
        let base = slug(request.key.as_deref().unwrap_or(&request.name));
        let mut id = base.clone();
        let mut n = 1;
        // An id whose old key is still to delete is not given out: the
        // retry would delete the new key.
        while held.iter().any(|h| h.record.id == id) || self.keys.is_orphaned(&KeyHandle::of(&id)) {
            n += 1;
            id = numbered(&base, n);
        }
        let handle = KeyHandle::of(&id);
        self.keys
            .keep(&handle, &key)
            .map_err(|_| refused(KEY_NOT_KEPT))?;
        held.push(Held {
            record: Record {
                id: id.clone(),
                name: request.name.trim().to_string(),
                key: request.key,
                format: request.format,
                url,
                secret: Some(handle.clone()),
                models,
            },
            serial: serial(),
            error: None,
            http: remote.http().clone(),
        });
        if let Err(e) = self.save(&held) {
            held.pop();
            self.keys.forget(&handle);
            let message = format!("the provider could not be saved: {e}");
            return Err(WireError::new(ErrorCode::Internal, message));
        }
        capsule_core::log::line(&format!("providers: connected {id}"));
        Ok(held.last().map(Held::shown).expect("just pushed"))
    }

    /// Disconnect a provider and forget its key.
    pub fn remove(&self, id: &str) -> Result<(), WireError> {
        let mut held = self.held();
        let Some(at) = held.iter().position(|h| h.record.id == id) else {
            return Err(not_found());
        };
        let removed = held.remove(at);
        if let Err(e) = self.save(&held) {
            held.insert(at, removed);
            let message = format!("the provider could not be removed: {e}");
            return Err(WireError::new(ErrorCode::Internal, message));
        }
        // A key the vault will not delete now is orphaned and saved as
        // such, so it is deleted again later.
        let retried = self.keys.retry();
        let deleted = self.keys.forget(&removed.record.handle());
        if retried || !deleted {
            if let Err(e) = self.save(&held) {
                capsule_core::log::line(&format!("providers: not saved: {e}"));
            }
        }
        capsule_core::log::line(&format!("providers: disconnected {id}"));
        Ok(())
    }

    /// Delete the keys of removed providers that the vault refused to
    /// delete before, and save what is left to delete.
    pub fn retry_orphans(&self) {
        if self.keys.retry() {
            let held = self.held();
            if let Err(e) = self.save(&held) {
                capsule_core::log::line(&format!("providers: not saved: {e}"));
            }
        }
    }

    /// The handles of removed providers' keys still to delete.
    pub fn orphaned(&self) -> Vec<KeyHandle> {
        self.keys.orphaned()
    }

    /// Test the provider `id`: list its models with the key its handle
    /// names, read now. Its state, models and error show the outcome.
    pub async fn test(&self, id: &str) -> Result<ModelProvider, WireError> {
        if !self.held().iter().any(|h| h.record.id == id) {
            return Err(not_found());
        }
        self.retry_orphans();
        if !self.relist(id).await {
            return Err(not_found());
        }
        let held = self.held();
        let shown = held.iter().find(|h| h.record.id == id).map(Held::shown);
        shown.ok_or_else(not_found)
    }

    /// List every provider's models again (at engine start), after
    /// deleting orphaned keys. One that cannot be listed keeps the models
    /// it had and shows why.
    pub async fn refresh(&self) {
        self.retry_orphans();
        let ids: Vec<String> = self.held().iter().map(|h| h.record.id.clone()).collect();
        for id in ids {
            self.relist(&id).await;
        }
    }

    /// List the provider `id`'s models again; `false` when there is none.
    async fn relist(&self, id: &str) -> bool {
        let (remote, serial) = {
            let held = self.held();
            let Some(h) = held.iter().find(|h| h.record.id == id) else {
                return false;
            };
            let key = self.keys.resolve(&h.record.handle());
            let remote =
                key.map(|key| Remote::on(h.record.format, &h.record.url, key, h.http.clone()));
            (remote, h.serial)
        };
        let outcome = match remote {
            Some(remote) => remote.models().await,
            None => Err(Refusal(KEY_GONE.into())),
        };
        let mut held = self.held();
        let Some(h) = held.iter_mut().find(|h| h.record.id == id) else {
            return false;
        };
        if h.serial != serial {
            // Edited meanwhile, and listed anew by the edit.
            return true;
        }
        match outcome {
            Ok(models) if !models.is_empty() => {
                h.record.models = models;
                h.error = None;
                if let Err(e) = self.save(&held) {
                    capsule_core::log::line(&format!("providers: not saved: {e}"));
                }
            }
            Ok(_) => h.error = Some(NO_MODELS.into()),
            Err(Refusal(why)) => h.error = Some(why),
        }
        true
    }
}
