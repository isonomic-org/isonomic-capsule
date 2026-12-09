// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The remote model providers the person connected with their own key.
//!
//! - **The list** is `providers.json` in the engine's own folder: each
//!   provider's id, name, format and address, and the models it listed
//!   last. Written whole to a temporary file and renamed into place.
//! - **The keys** are in a [`Vault`] (the computer's key store),
//!   under `provider:<id>`. A key is never written to the file, a log, a
//!   reply or an event.
//! - **A provider's models** have the id `<provider id>/<its own id>`.
//! - **What they used** is in `remote-usage.json` beside the list
//!   ([`crate::remote_usage`]).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use isonomic_proto::providers::{AddProvider, ModelProvider, ProviderFormat, ProviderState};
use isonomic_proto::{ErrorCode, ModelInfo, WireError};
use serde::{Deserialize, Serialize};

use crate::remote::{Listed, Refusal, Remote};
use crate::remote_usage::UsageBook;

use vault::names::provider_key as key_name;
use vault::Vault;

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    format: ProviderFormat,
    url: String,
    #[serde(default)]
    models: Vec<Listed>,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    version: u32,
    providers: Vec<Record>,
}

struct Held {
    record: Record,
    /// Why its models could not be listed when last tried.
    error: Option<String>,
    /// The one HTTP client every call to it goes through.
    http: reqwest::Client,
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
    keys: Arc<dyn Vault>,
    held: Mutex<Vec<Held>>,
    /// How long a provider may go quiet before a call to it ends.
    quiet: std::time::Duration,
    /// How long a finish waits for the usage after it ([`crate::remote_hold`]).
    hold: std::time::Duration,
    /// What their models used, kept beside the list.
    usage: Arc<UsageBook>,
}

fn refused(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::ProviderRefused, message)
}

/// Lowercase letters, digits and dashes, from the catalogue key or the
/// name; never empty, never with a slash.
fn slug(text: &str) -> String {
    slug_of(text, ID_LENGTH)
}

/// The id of the `n`th provider under one name: the slug, cut so that the
/// number fits and the whole is still a slug.
fn numbered(base: &str, n: usize) -> String {
    let number = format!("-{n}");
    let stem = slug_of(base, ID_LENGTH.saturating_sub(number.len()));
    format!("{stem}{number}")
}

/// The most characters an id has.
const ID_LENGTH: usize = 48;

fn slug_of(text: &str, length: usize) -> String {
    let mut slug = String::new();
    for c in text.trim().chars().take(length) {
        match c {
            c if c.is_ascii_alphanumeric() => slug.push(c.to_ascii_lowercase()),
            _ if !slug.ends_with('-') && !slug.is_empty() => slug.push('-'),
            _ => {}
        }
    }
    match slug.trim_end_matches('-') {
        "" => "provider".to_string(),
        slug => slug.to_string(),
    }
}

/// The address as the engine will call it: `https`, or `http` to this
/// computer alone; no sign-in in the address, no query.
fn address(url: &str) -> Result<String, WireError> {
    let bad = || refused("A provider's address must be a web address that starts with https://.");
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| bad())?;
    let host = parsed.host_str().ok_or_else(bad)?;
    let local = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    let allowed = match parsed.scheme() {
        "https" => true,
        "http" => local,
        _ => false,
    };
    let plain = parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none();
    match allowed && plain {
        true => Ok(parsed.as_str().trim_end_matches('/').to_string()),
        false => Err(bad()),
    }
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
        let records = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<File>(&bytes)
                .map(|f| f.providers)
                .map_err(|e| unreadable(e.to_string()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(unreadable(e.to_string())),
        };
        // The file is not trusted: a record whose address the rule would
        // refuse today is left out, so an edited file cannot send a key
        // anywhere a person could not have typed.
        let held = records
            .into_iter()
            .filter(|record| {
                let kept = address(&record.url).is_ok_and(|url| url == record.url)
                    && slug(&record.id) == record.id;
                if !kept {
                    let line =
                        format!("providers: left out {}: its record is not valid", record.id);
                    capsule_core::log::line(&line);
                }
                kept
            })
            .map(|record| Held {
                http: Remote::client(&record.url, crate::remote::QUIET),
                record,
                error: None,
            })
            .collect();
        Ok(Self {
            path,
            keys,
            held: Mutex::new(held),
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
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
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
        let (record, listed, http) = {
            let held = self.held();
            let found = held.iter().find(|h| h.record.id == provider)?;
            let listed = found
                .record
                .models
                .iter()
                .find(|m| m.id == upstream)?
                .clone();
            (found.record.clone(), listed, found.http.clone())
        };
        let key = self.keys.get(&key_name(provider)).ok().flatten()?;
        let key = String::from_utf8(key).ok()?;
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
            let message = "a provider needs a name";
            return Err(WireError::new(ErrorCode::BadRequest, message));
        }
        if !matches!(
            request.format,
            ProviderFormat::Chat | ProviderFormat::Messages
        ) {
            return Err(refused("This engine does not know that provider format."));
        }
        let url = address(&request.url)?;
        let key = request.secret.reveal().trim().to_string();
        if key.is_empty() {
            return Err(refused("A provider needs a key."));
        }
        let http = Remote::client(&url, self.quiet);
        let remote = Remote::on(request.format, &url, key.clone(), http);
        let models = remote.models().await.map_err(|Refusal(why)| refused(why))?;
        if models.is_empty() {
            return Err(refused("The provider lists no models for this key."));
        }
        let mut held = self.held();
        let base = slug(request.key.as_deref().unwrap_or(&request.name));
        let mut id = base.clone();
        let mut n = 1;
        while held.iter().any(|h| h.record.id == id) {
            n += 1;
            id = numbered(&base, n);
        }
        self.keys
            .set(&key_name(&id), key.as_bytes())
            .map_err(|_| refused("The key could not be kept in this computer's key store."))?;
        held.push(Held {
            record: Record {
                id: id.clone(),
                name: request.name.trim().to_string(),
                key: request.key,
                format: request.format,
                url,
                models,
            },
            error: None,
            http: remote.http().clone(),
        });
        if let Err(e) = self.save(&held) {
            held.pop();
            let _ = self.keys.delete(&key_name(&id));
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
            let message = format!("no provider {id}");
            return Err(WireError::new(ErrorCode::ProviderNotFound, message));
        };
        let removed = held.remove(at);
        if let Err(e) = self.save(&held) {
            held.insert(at, removed);
            let message = format!("the provider could not be removed: {e}");
            return Err(WireError::new(ErrorCode::Internal, message));
        }
        if let Err(e) = self.keys.delete(&key_name(id)) {
            capsule_core::log::line(&format!("providers: {id}'s key was not deleted: {e}"));
        }
        capsule_core::log::line(&format!("providers: disconnected {id}"));
        Ok(())
    }

    /// List every provider's models again (at engine start). One that
    /// cannot be listed keeps the models it had and shows why.
    pub async fn refresh(&self) {
        let ids: Vec<String> = self.held().iter().map(|h| h.record.id.clone()).collect();
        for id in ids {
            let remote = {
                let held = self.held();
                let Some(h) = held.iter().find(|h| h.record.id == id) else {
                    continue;
                };
                let key = self.keys.get(&key_name(&id)).ok().flatten();
                let key = key.and_then(|k| String::from_utf8(k).ok());
                key.map(|key| Remote::on(h.record.format, &h.record.url, key, h.http.clone()))
            };
            let outcome = match remote {
                Some(remote) => remote.models().await,
                None => Err(Refusal(
                    "Its key is not in this computer's key store. Connect it again.".into(),
                )),
            };
            let mut held = self.held();
            let Some(h) = held.iter_mut().find(|h| h.record.id == id) else {
                continue;
            };
            match outcome {
                Ok(models) if !models.is_empty() => {
                    h.record.models = models;
                    h.error = None;
                    if let Err(e) = self.save(&held) {
                        capsule_core::log::line(&format!("providers: not saved: {e}"));
                    }
                }
                Ok(_) => h.error = Some("The provider lists no models for this key.".into()),
                Err(Refusal(why)) => h.error = Some(why),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_this_computer_is_an_address() {
        assert_eq!(
            address("https://models.example.com/v1/").unwrap(),
            "https://models.example.com/v1"
        );
        assert!(address("http://127.0.0.1:8080/v1").is_ok());
        assert!(address("http://localhost:1234").is_ok());
        for bad in [
            "http://models.example.com/v1",
            "https://user:pass@models.example.com",
            "https://models.example.com/v1?key=1",
            "file:///etc/passwd",
            "models.example.com",
            "",
        ] {
            let error = address(bad).unwrap_err();
            assert_eq!(error.code, ErrorCode::ProviderRefused, "{bad}");
        }
    }

    #[test]
    fn an_id_is_a_slug_and_never_has_a_slash() {
        assert_eq!(slug("Example Models"), "example-models");
        assert_eq!(slug("a/b//c"), "a-b-c");
        assert_eq!(slug(" -- "), "provider");
    }

    #[test]
    fn a_numbered_id_is_still_a_slug_however_long_the_name() {
        for length in [1, 46, 47, 48, 60] {
            let base = slug(&"a".repeat(length));
            for n in [2, 10, 100] {
                let id = numbered(&base, n);
                assert_eq!(slug(&id), id, "{length} {n}");
                assert!(id.ends_with(&format!("-{n}")), "{id}");
            }
        }
        assert_eq!(numbered("example", 2), "example-2");
        assert_eq!(
            numbered(&slug(&format!("{}-b", "a".repeat(45))), 2).len(),
            47
        );
    }
}
