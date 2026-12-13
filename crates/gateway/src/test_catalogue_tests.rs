// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use isonomic_model_library::Manifest;

use super::*;

fn catalogue(url: &str) -> String {
    let hash = "a".repeat(64);
    format!(
        r#"{{"default_chat":"tiny","models":[{{"id":"tiny","name":"Tiny","file_name":"tiny.gguf","source_url":"{url}","sha256":"{hash}","size_bytes":10,"context_length":4096,"capabilities":["chat"],"license":{{"name":"MIT","commercial_use":true,"url":"https://example.invalid/l"}}}}]}}"#
    )
}

fn url_of(catalogue: &TestCatalogue) -> String {
    let entry = &catalogue.manifest.entries()[0];
    (catalogue.source())(entry).url
}

#[test]
fn a_model_on_this_computer_is_fetched_from_its_own_address() {
    for url in [
        "http://127.0.0.1:4321/tiny.gguf",
        "http://[::1]:4321/tiny.gguf",
    ] {
        let read = TestCatalogue::parse(&catalogue(url)).unwrap();
        assert_eq!(url_of(&read), url);
        // The manifest itself holds only an address its rules accept.
        let entry = &read.manifest.entries()[0];
        assert!(entry.source_url.starts_with("https://"), "{entry:?}");
        assert_eq!(entry.sha256, "a".repeat(64), "the checksum is kept");
    }
    // An https source is the manifest's own.
    let read = TestCatalogue::parse(&catalogue("https://example.invalid/t.gguf")).unwrap();
    assert_eq!(url_of(&read), "https://example.invalid/t.gguf");
}

#[test]
fn only_this_computer_may_be_reached_in_the_clear() {
    for url in [
        "http://example.invalid/tiny.gguf",
        "http://10.0.0.2/tiny.gguf",
        "http://user:secret@127.0.0.1:4321/tiny.gguf",
        // A name is the system's to resolve: only the address itself.
        "http://localhost:4321/tiny.gguf",
        "file:///tmp/tiny.gguf",
        "ftp://127.0.0.1/tiny.gguf",
    ] {
        let error = TestCatalogue::parse(&catalogue(url)).unwrap_err();
        assert!(error.contains("https"), "{url}: {error}");
    }
}

#[test]
fn the_built_in_rules_never_take_an_address_on_this_computer() {
    for url in ["http://127.0.0.1:4321/tiny.gguf", "file:///tmp/tiny.gguf"] {
        assert!(Manifest::from_json(&catalogue(url)).is_err(), "{url}");
    }
    // The built-in manifest's sources are all https, and are fetched there.
    for entry in Manifest::builtin().entries() {
        assert!(
            entry.source_url.starts_with("https://"),
            "{}",
            entry.meta.id
        );
    }
}

#[test]
fn every_other_rule_of_the_manifest_holds() {
    let bad_hash = catalogue("http://127.0.0.1:1/t.gguf").replace(&"a".repeat(64), "ABC");
    assert!(TestCatalogue::parse(&bad_hash)
        .unwrap_err()
        .contains("sha256"));
    assert!(TestCatalogue::parse("{}").is_err());
    assert!(TestCatalogue::parse("not json").is_err());
    let split = catalogue("http://127.0.0.1:1/t.gguf").replace(
        r#""capabilities""#,
        r#""files":[{"file_name":"a.gguf","source_url":"https://x.invalid/a","sha256":"b","size_bytes":1}],"capabilities""#,
    );
    assert!(TestCatalogue::parse(&split)
        .unwrap_err()
        .contains("several files"));
}

#[test]
fn a_catalogue_is_read_from_an_absolute_path_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    std::fs::write(&path, catalogue("http://127.0.0.1:1/t.gguf")).unwrap();
    assert!(TestCatalogue::read(&path).is_ok());
    assert!(TestCatalogue::read(Path::new("models.json"))
        .unwrap_err()
        .contains("absolute"));
    let missing = TestCatalogue::read(&dir.path().join("none.json")).unwrap_err();
    assert!(missing.contains("none.json"), "{missing}");
}

#[test]
fn the_floor_is_whole_bytes() {
    assert_eq!(memory_floor("1073741824"), Ok(1 << 30));
    assert_eq!(memory_floor(" 0 "), Ok(0));
    assert!(memory_floor("1 GiB").is_err());
    assert!(memory_floor("-1").is_err());
}
