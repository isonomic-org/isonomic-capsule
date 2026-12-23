// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The connections file: `connections.json` in the engine's own folder.
//! Written whole to a part file, synced and renamed into place, and the
//! folder synced after it (`capsule_core::durable`), so a crash or a power
//! cut leaves the old list or the new one, never half of one or an empty
//! file.

use crate::record::Record;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
struct File {
    version: u32,
    connections: Vec<Record>,
}

pub(crate) struct Store {
    path: PathBuf,
}

impl Store {
    pub(crate) fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("connections.json"),
        }
    }

    /// The folder the file is in: the engine's own.
    pub(crate) fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    pub(crate) fn load(&self) -> Result<Vec<Record>, String> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice::<File>(&bytes)
                .map(|f| f.connections)
                .map_err(|e| format!("the connections file could not be read: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("the connections file could not be read: {e}")),
        }
    }

    pub(crate) fn save(&self, records: &[Record]) -> Result<(), String> {
        let file = File {
            version: 1,
            connections: records.to_vec(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        capsule_core::durable::write(&self.path, &bytes).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str) -> Record {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "Notes",
            "server": {"kind": "remote", "url": "https://tools.example/mcp"}
        }))
        .unwrap()
    }

    #[test]
    fn the_list_is_replaced_whole_and_nothing_is_left_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        assert!(store.load().unwrap().is_empty());
        store.save(&[record("a"), record("b")]).unwrap();
        store.save(&[record("b")]).unwrap();
        let ids: Vec<String> = store.load().unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, ["b"]);
        let beside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(beside, ["connections.json"]);
    }

    #[test]
    fn a_save_that_fails_keeps_the_list_that_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        store.save(&[record("a")]).unwrap();
        // The folder is gone from under the store: a file stands where it
        // was, so no part file can be made.
        let gone = Store::new(&dir.path().join("connections.json"));
        assert!(gone.save(&[record("b")]).is_err());
        let ids: Vec<String> = store.load().unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, ["a"]);
    }
}
