// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where a session's commands run. A run on another of the person's
//! devices is never driven from here: this engine asks that device's
//! engine, which checks that this device may use it, gives the run a
//! workspace of its own and runs it in its own sandbox. The person's
//! approval, and every decision about the session, stay here.

use serde::{Deserialize, Serialize};

/// One of the person's devices, as the device network names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(String);

impl DeviceId {
    /// A device id, when it could name a folder and nothing else: letters,
    /// digits, `-` and `_`, at most 128 of them.
    pub fn new(id: impl Into<String>) -> Result<Self, String> {
        let id = id.into();
        let safe = !id.is_empty()
            && id.len() <= 128
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        match safe {
            true => Ok(Self(id)),
            false => Err(format!("device id {id:?} is not one the engine takes")),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a command runs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "on", content = "device", rename_all = "snake_case")]
pub enum Placement {
    /// In this engine's own sandbox.
    #[default]
    Here,
    /// On another device, by its engine, in that device's sandbox.
    Device(DeviceId),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_id_names_one_folder_only() {
        for bad in ["", "..", "a/b", "a b", &"x".repeat(129)] {
            assert!(DeviceId::new(bad).is_err(), "{bad}");
        }
        assert_eq!(DeviceId::new("dev_01-a").unwrap().as_str(), "dev_01-a");
    }

    #[test]
    fn a_placement_reads_as_where_it_runs() {
        let here = serde_json::to_value(Placement::Here).unwrap();
        assert_eq!(here, serde_json::json!({"on": "here"}));
        let there = Placement::Device(DeviceId::new("d1").unwrap());
        let value = serde_json::to_value(&there).unwrap();
        assert_eq!(value, serde_json::json!({"on": "device", "device": "d1"}));
        assert_eq!(serde_json::from_value::<Placement>(value).unwrap(), there);
    }
}
