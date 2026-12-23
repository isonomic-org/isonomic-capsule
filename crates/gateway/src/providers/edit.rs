// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Changing a connected provider in place: its name, its address, its key.
//! Its id, catalogue key and format never change, so its models keep their
//! ids. All of an edit is kept or none of it.

use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::providers::ModelProvider;
use isonomic_proto::{ErrorCode, WireError};

use super::{not_found, refused, serial, Held, Providers, KEY_GONE, KEY_NOT_KEPT, NO_MODELS};
use crate::provider_rules::{address, invalid};
use crate::remote::{Refusal, Remote};

/// What to change of the provider `id`; a field left out stays as it is.
/// The secret's `Debug` is redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEdit {
    pub id: String,
    pub name: Option<String>,
    pub url: Option<String>,
    /// The person's new key: it replaces the kept one.
    pub secret: Option<ConnectionSecret>,
}

impl Providers {
    /// Change a provider. A new address or key is tried first, by listing
    /// the provider's models with what the provider would then have.
    pub async fn edit(&self, edit: ProviderEdit) -> Result<ModelProvider, WireError> {
        let _one = self.editing.lock().await;
        let id = edit.id.as_str();
        let (record, before) = {
            let held = self.held();
            let found = held.iter().find(|h| h.record.id == id);
            let found = found.ok_or_else(|| not_found(id))?;
            (found.record.clone(), found.serial)
        };
        let name = edit.name.as_deref().map(str::trim);
        if name == Some("") {
            return Err(invalid("name", "must not be empty"));
        }
        let url = edit.url.as_deref().map(address).transpose()?;
        let secret = edit.secret.as_ref().map(|s| s.reveal().trim());
        if secret == Some("") {
            return Err(invalid("secret", "must not be empty"));
        }

        let mut changed = record;
        if let Some(name) = name {
            changed.name = name.to_string();
        }
        let handle = changed.handle();
        let mut http = None;
        if url.is_some() || secret.is_some() {
            changed.url = url.unwrap_or(changed.url);
            let key = secret
                .map(str::to_string)
                .or_else(|| self.keys.resolve(&handle))
                .ok_or_else(|| refused(KEY_GONE))?;
            let client = Remote::client(&changed.url, self.quiet);
            let remote = Remote::on(changed.format, &changed.url, key, client.clone());
            changed.models = remote.models().await.map_err(|Refusal(why)| refused(why))?;
            if changed.models.is_empty() {
                return Err(refused(NO_MODELS));
            }
            http = Some(client);
        }

        let mut held = self.held();
        // Removed while its new address was tried, and perhaps connected
        // again: not the provider this edit was for.
        let at = held
            .iter()
            .position(|h| h.record.id == id && h.serial == before)
            .ok_or_else(|| not_found(id))?;
        let old = &held[at];
        let new = match http {
            Some(http) => Held {
                record: changed,
                serial: serial(),
                error: None,
                http,
            },
            None => {
                // Its models may have been listed again since.
                changed.models = old.record.models.clone();
                Held {
                    record: changed,
                    serial: old.serial,
                    error: old.error.clone(),
                    http: old.http.clone(),
                }
            }
        };
        let old_key = secret.and_then(|_| self.keys.resolve(&handle));
        if let Some(secret) = secret {
            self.keys
                .keep(&handle, secret)
                .map_err(|_| refused(KEY_NOT_KEPT))?;
        }
        let old = std::mem::replace(&mut held[at], new);
        if let Err(e) = self.save(&held) {
            held[at] = old;
            if secret.is_some() {
                let back = match old_key {
                    Some(key) => self.keys.keep(&handle, &key).is_ok(),
                    None => self.keys.forget(&handle),
                };
                if !back {
                    capsule_core::log::line(&format!(
                        "providers: the key {id} had before could not be put back"
                    ));
                }
            }
            let message = format!("the provider could not be saved: {e}");
            return Err(WireError::new(ErrorCode::Internal, message));
        }
        capsule_core::log::line(&format!("providers: changed {id}"));
        Ok(held[at].shown())
    }
}
