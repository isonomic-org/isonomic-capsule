// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An app's preset over an engine restart: stored again as it was, it is
//! the same version, and sessions are made from it.

use std::path::Path;
use std::sync::Arc;

use agents::{deps::EngineLocale, EngineAgents, EngineScopes, Parts, SqliteSessionStore};
use broker::{Agents as _, AgentsAnswer, Apps, TokenKey};
use capsule_core::{Profile, SystemClock};
use harness_host::ScriptedModel;
use isonomic_proto::agents::{CreateSession, PutPreset};
use isonomic_proto::{Call, Manifest, Reply};
use registry::GrantStore;

const PRESET: &str = r#"
    id = "own"
    version = 1
    name = "Own"
    class = "interactive"
    [model]
    id = "local:default"
    reasoning = "off"
    [limits]
    tokens = 1000
    steps = 8
    wall_ms = 60000
    [[prompt]]
    id = "base"
    text = "Be brief."
"#;

async fn engine(registry: &Path) -> EngineAgents {
    let apps = Arc::new(Apps::new(
        GrantStore::in_memory().unwrap(),
        TokenKey::fixed([9; 32]),
    ));
    let parts = Parts {
        store: Arc::new(SqliteSessionStore::open(registry).unwrap()),
        scopes: Arc::new(EngineScopes::new(apps, Arc::new(SystemClock))),
        model: Arc::new(ScriptedModel::default()),
        locale: EngineLocale {
            zone: "UTC".into(),
            offset_minutes: 0,
            language: "en".into(),
        },
        profile: Profile::Standard,
        engine_tools: false,
        commands: None,
        gateway: None,
        connections: None,
    };
    agents::start(parts).await.unwrap()
}

fn manifest() -> Manifest {
    serde_json::from_value(serde_json::json!({
        "id": "com.isonomic.notes", "name": "Notes", "version": "0.1.0",
        "icon": "note", "capabilities": {"agents": {}}
    }))
    .unwrap()
}

async fn reply(agents: &EngineAgents, call: Call) -> Reply {
    match agents.answer(Some(&manifest()), call).await {
        Ok(AgentsAnswer::Reply(reply)) => reply,
        Ok(_) => panic!("not a reply"),
        Err(e) => panic!("{e:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preset_stored_again_after_a_restart_is_the_same_version() {
    let dir = tempfile::tempdir().unwrap();
    let registry = dir.path().join("registry.db");
    let mut versions = Vec::new();
    for _start in 0..3 {
        let agents = engine(&registry).await;
        let put = PutPreset {
            text: PRESET.to_string(),
        };
        let Reply::PresetSaved { reference } = reply(&agents, Call::PresetsPut(put)).await else {
            panic!("not saved");
        };
        versions.push(reference.version);
        let create = Call::SessionsCreate(CreateSession::new("own"));
        let made = reply(&agents, create).await;
        assert!(matches!(made, Reply::SessionCreated { .. }), "{made:?}");
    }
    assert_eq!(versions, [1, 1, 1]);
}
