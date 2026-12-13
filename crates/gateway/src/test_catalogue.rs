// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A test model catalogue, read in place of the built-in one when
//! [`MANIFEST_ENV`] names a file, so a test of the whole engine can
//! download a model it serves itself, without the network.
//!
//! The file has the built-in manifest's format. Its `source_url` may also
//! be a plain address on this computer (`http://127.0.0.1:<port>/…`,
//! or `http://[::1]:<port>/…`, written as the address itself). Every other
//! rule of the manifest holds, the checksum included: a download whose
//! SHA-256 differs is discarded as always. Such an address is accepted only
//! here: the built-in manifest, and any manifest read by
//! `Manifest::from_json`, still takes https only.
//!
//! [`MEMORY_FLOOR_ENV`] lowers the memory floor (`crate::MEMORY_FLOOR`),
//! and only together with a test catalogue, so a test machine with less
//! memory still gets a model. A normal run never reads it.

use std::collections::HashMap;
use std::path::Path;

use isonomic_model_library::{Manifest, ModelEntry};

/// The test catalogue's file, an absolute path.
pub const MANIFEST_ENV: &str = "ISONOMIC_MODEL_MANIFEST";
/// The memory floor, in bytes, with a test catalogue.
pub const MEMORY_FLOOR_ENV: &str = "ISONOMIC_MODEL_MEMORY_FLOOR";

/// A test catalogue: its manifest and where each entry is really fetched.
pub struct TestCatalogue {
    pub manifest: Manifest,
    local: HashMap<String, String>,
}

impl std::fmt::Debug for TestCatalogue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestCatalogue")
            .field("models", &self.manifest.entries().len())
            .field("local", &self.local)
            .finish()
    }
}

/// Whether `url` is a plain address on this computer.
fn local_address(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    // The address itself, never a name: what a name stands for is the
    // system's to say.
    url.scheme() == "http"
        && url.host_str() != Some("localhost")
        && crate::redirects::local(&url)
        && url.username().is_empty()
        && url.password().is_none()
}

impl TestCatalogue {
    /// Read the catalogue at `path`.
    pub fn read(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err(format!("{MANIFEST_ENV} must be an absolute path"));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("the test model catalogue {}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("the test model catalogue {}: {e}", path.display()))
    }

    /// Parse a test catalogue's text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
        let mut local = HashMap::new();
        let models = value["models"]
            .as_array_mut()
            .ok_or("it has no \"models\" list")?;
        for (index, model) in models.iter_mut().enumerate() {
            let url = model["source_url"].as_str().unwrap_or_default().to_string();
            if !local_address(&url) {
                // Checked by the manifest's own rules: https only.
                continue;
            }
            let id = model["id"].as_str().unwrap_or_default().to_string();
            if model["files"].as_array().is_some_and(|f| !f.is_empty()) {
                return Err(format!(
                    "model {id}: a model of several files cannot come from this computer"
                ));
            }
            // A stand-in the manifest's rules accept; the real address is
            // given to the download only.
            model["source_url"] = format!("https://test-catalogue.invalid/{index}").into();
            local.insert(id, url);
        }
        let manifest = Manifest::from_json(&value.to_string()).map_err(|e| e.to_string())?;
        Ok(Self { manifest, local })
    }

    /// Where `entry`'s file is fetched from: its address on this computer,
    /// or the manifest's own.
    pub fn source(&self) -> crate::Source {
        let local = self.local.clone();
        Box::new(move |entry: &ModelEntry| {
            let mut spec = entry.spec();
            if let Some(url) = local.get(entry.meta.id.as_str()) {
                spec.url = url.clone();
            }
            spec
        })
    }
}

impl crate::Gateway {
    /// Offer local models from `bytes` of memory up, in place of
    /// [`crate::MEMORY_FLOOR`]: for a test catalogue only.
    pub fn with_memory_floor(mut self, bytes: u64) -> Self {
        self.memory_floor = bytes;
        self
    }
}

/// The memory floor a test catalogue asks for: `raw` as whole bytes.
pub fn memory_floor(raw: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .map_err(|_| format!("{MEMORY_FLOOR_ENV}={raw:?} is not a number of bytes"))
}

#[cfg(test)]
#[path = "test_catalogue_tests.rs"]
mod tests;
