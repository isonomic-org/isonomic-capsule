// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The providers file is not trusted: a record the address rule would
//! refuse is left out when the engine starts, so an edited file cannot
//! send a key anywhere a person could not have typed.

use std::sync::Arc;

use gateway::providers::Providers;
use vault::MemoryVault;

fn record(id: &str, url: &str) -> String {
    format!(
        r#"{{"id":"{id}","name":"{id}","format":"chat","url":"{url}","models":[{{"id":"m","name":"m"}}]}}"#
    )
}

#[test]
fn an_edited_record_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let records = [
        record("kept", "https://models.example.com/v1"),
        record("own", "http://127.0.0.1:8080/v1"),
        record("plain", "http://models.example.com/v1"),
        record("signed", "https://someone@models.example.com/v1"),
        record("asked", "https://models.example.com/v1?to=elsewhere"),
        record("Not/An-Id", "https://models.example.com/v1"),
    ];
    let file = format!(r#"{{"version":1,"providers":[{}]}}"#, records.join(","));
    std::fs::write(dir.path().join("providers.json"), file).unwrap();

    let providers = Providers::open(dir.path(), Arc::new(MemoryVault::default())).unwrap();
    let ids: Vec<_> = providers.list().into_iter().map(|p| p.id).collect();
    assert_eq!(ids, ["kept", "own"]);
    assert_eq!(providers.models().len(), 2);
}
