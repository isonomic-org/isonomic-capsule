// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Writing a report into the Capsule's `reports/pending/`, beside the
//! window's and named as the window names its own
//! (`<unix millis, 16 digits>-<kind>.json`), so the window lists, shows and
//! prunes them with its own. Each is written to a part file, synced, and
//! only then given its name, so the window never reads half a report and a
//! power cut loses none that was saved. A name is claimed only if it is
//! free, so two reports of one kind in the same millisecond both stay.
//! Part files left by a write that was killed are swept when the store is
//! opened. Nothing here sends.

use std::path::{Path, PathBuf};

use capsule_core::durable;
use serde::Serialize;
use serde_json::Value;

/// At most this many reports are kept; the oldest go first. The window's
/// own limit.
pub const KEEP_MOST: usize = 20;

pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// The store inside the Capsule at `capsule`.
    pub fn in_capsule(capsule: &Path) -> Self {
        let dir = capsule.join("reports").join("pending");
        durable::sweep_folder(&dir);
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Write `document` as a new report.
    pub fn save(
        &self,
        kind: &str,
        document: &impl Serialize,
        unix_millis: u128,
    ) -> std::io::Result<PathBuf> {
        let bytes = serde_json::to_string_pretty(document).map_err(std::io::Error::other)?;
        let mut path = self.dir.join(format!("{unix_millis:016}-{kind}.json"));
        let mut n = 1;
        loop {
            match durable::create_new(&path, bytes.as_bytes()) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    path = self.dir.join(format!("{unix_millis:016}-{kind}-{n}.json"));
                    n += 1;
                }
                Err(e) => return Err(e),
            }
        }
        self.keep_most();
        Ok(path)
    }

    /// Write `document` over the report at `path`, whole and synced, so
    /// the window never reads half of it.
    pub fn replace(&self, path: &Path, document: &Value) -> std::io::Result<()> {
        let bytes = serde_json::to_string_pretty(document).map_err(std::io::Error::other)?;
        durable::write(path, bytes.as_bytes())
    }

    /// Every kept report's path, oldest first.
    pub fn pending(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        paths.sort();
        paths
    }

    /// A service failing in a loop must not fill the folder.
    fn keep_most(&self) {
        let pending = self.pending();
        let excess = pending.len().saturating_sub(KEEP_MOST);
        for path in pending.iter().take(excess) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reports_are_named_as_the_windows_and_kept_to_a_limit() {
        let capsule = tempfile::tempdir().unwrap();
        let store = Store::in_capsule(capsule.path());
        let first = store
            .save("service_failed", &json!({"kind": "service_failed"}), 1_000)
            .unwrap();
        assert_eq!(
            first.file_name().unwrap(),
            "0000000000001000-service_failed.json"
        );
        let again = store
            .save("service_failed", &json!({"kind": "service_failed"}), 1_000)
            .unwrap();
        assert_eq!(
            again.file_name().unwrap(),
            "0000000000001000-service_failed-1.json"
        );
        for i in 0..KEEP_MOST {
            store
                .save("panic", &json!({"kind": "panic"}), 2_000 + i as u128)
                .unwrap();
        }
        let pending = store.pending();
        assert_eq!(pending.len(), KEEP_MOST);
        assert!(!pending.contains(&first));
        let parts = std::fs::read_dir(store.dir())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "part"))
            .count();
        assert_eq!(parts, 0);
    }

    #[test]
    fn reports_saved_at_once_with_one_kind_and_millisecond_all_stay() {
        let capsule = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(Store::in_capsule(capsule.path()));
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let store = std::sync::Arc::clone(&store);
                std::thread::spawn(move || {
                    let doc = json!({"kind": "panic", "n": i});
                    store.save("panic", &doc, 5_000).unwrap()
                })
            })
            .collect();
        let mut saved: Vec<PathBuf> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        saved.sort();
        saved.dedup();
        assert_eq!(saved.len(), 8);
        assert_eq!(store.pending(), saved);
        let mut seen: Vec<u64> = saved
            .iter()
            .map(|p| {
                let doc: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
                doc["n"].as_u64().unwrap()
            })
            .collect();
        seen.sort();
        assert_eq!(seen, (0..8).collect::<Vec<u64>>());
    }

    #[test]
    fn part_files_a_killed_save_left_are_swept_when_the_store_opens() {
        let capsule = tempfile::tempdir().unwrap();
        let dir = capsule.path().join("reports").join("pending");
        std::fs::create_dir_all(&dir).unwrap();
        // No process has this pid: its writer was killed mid-write.
        let left = dir.join(format!(".0000000000001000-panic.json.{}-0.part", i32::MAX));
        std::fs::write(&left, b"{").unwrap();
        let store = Store::in_capsule(capsule.path());
        assert!(!left.exists());
        assert!(store.pending().is_empty());
    }
}
