// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which model catalogue the engine serves: the built-in one, or a test
//! catalogue named by `ISONOMIC_MODEL_MANIFEST` (`gateway::test_catalogue`),
//! with its lower memory floor when `ISONOMIC_MODEL_MEMORY_FLOOR` gives one.
//! The floor is read only with a test catalogue; a normal run ignores it and
//! says so.

use std::path::Path;

use gateway::test_catalogue::{memory_floor, TestCatalogue, MANIFEST_ENV, MEMORY_FLOOR_ENV};
use isonomic_model_library::Manifest;

/// The catalogue chosen, and what the engine's log says of it.
pub struct Chosen {
    pub manifest: Manifest,
    /// Where a test catalogue's models are fetched; `None` for the built-in.
    pub source: Option<gateway::Source>,
    pub memory_floor: Option<u64>,
    pub notes: Vec<String>,
}

/// Choose from the variables `var` reads. A test catalogue that cannot be
/// read, or a floor that is not a number, is an error: a test asked for it.
pub fn choose(var: impl Fn(&str) -> Option<String>) -> Result<Chosen, String> {
    let floor = var(MEMORY_FLOOR_ENV);
    let Some(path) = var(MANIFEST_ENV) else {
        let notes = floor
            .map(|_| format!("{MEMORY_FLOOR_ENV} is read only with {MANIFEST_ENV}; ignored"))
            .into_iter()
            .collect();
        return Ok(Chosen {
            manifest: Manifest::builtin(),
            source: None,
            memory_floor: None,
            notes,
        });
    };
    let read = TestCatalogue::read(Path::new(&path))?;
    let memory_floor = floor.as_deref().map(memory_floor).transpose()?;
    let mut notes = vec![format!(
        "model catalogue: the test catalogue {path} ({} models)",
        read.manifest.entries().len()
    )];
    if let Some(bytes) = memory_floor {
        notes.push(format!(
            "model memory floor: {bytes} bytes ({MEMORY_FLOOR_ENV})"
        ));
    }
    Ok(Chosen {
        source: Some(read.source()),
        manifest: read.manifest,
        memory_floor,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOGUE: &str = r#"{"default_chat":"tiny","models":[{"id":"tiny","name":"Tiny","file_name":"tiny.gguf","source_url":"http://127.0.0.1:9/tiny.gguf","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size_bytes":10,"context_length":4096,"capabilities":["chat"],"license":{"name":"MIT","commercial_use":true,"url":"https://example.invalid/l"}}]}"#;

    fn vars(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn without_a_test_catalogue_the_built_in_one_and_the_real_floor_hold() {
        let chosen = choose(vars(&[(MEMORY_FLOOR_ENV, "0".into())])).unwrap();
        assert_eq!(chosen.manifest, Manifest::builtin());
        assert!(chosen.source.is_none());
        assert_eq!(chosen.memory_floor, None);
        assert!(chosen.notes[0].contains("ignored"), "{:?}", chosen.notes);
        assert!(choose(vars(&[])).unwrap().notes.is_empty());
    }

    #[test]
    fn a_test_catalogue_brings_its_sources_and_its_floor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        std::fs::write(&path, CATALOGUE).unwrap();
        let path = path.to_string_lossy().into_owned();
        let chosen = choose(vars(&[
            (MANIFEST_ENV, path.clone()),
            (MEMORY_FLOOR_ENV, "1073741824".into()),
        ]))
        .unwrap();
        assert_eq!(chosen.memory_floor, Some(1 << 30));
        let entry = &chosen.manifest.entries()[0];
        let source = chosen.source.unwrap();
        assert_eq!(source(entry).url, "http://127.0.0.1:9/tiny.gguf");
        assert!(chosen.notes[0].contains("test catalogue"));

        let floorless = choose(vars(&[(MANIFEST_ENV, path.clone())])).unwrap();
        assert_eq!(floorless.memory_floor, None);
        let bad = vars(&[(MANIFEST_ENV, path), (MEMORY_FLOOR_ENV, "lots".into())]);
        assert!(choose(bad).is_err());
        let missing = vars(&[(MANIFEST_ENV, "/nowhere/models.json".into())]);
        assert!(choose(missing).is_err());
    }
}
