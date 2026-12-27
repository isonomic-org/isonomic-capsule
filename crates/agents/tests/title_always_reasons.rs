// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A model that always reasons cannot answer with reasoning off, so its
//! title asks with no reasoning choice at all, whatever the turn asked.
//! The fake model server records what it was sent.

use std::sync::Arc;
use std::time::Duration;

use agents::GatewayModel;
use capsule_core::{RamDenial, RamGate};
use gateway::{Gateway, ReasoningPolicy};
use harness_host::{CancelToken, ModelClient};
use harness_log::history::TITLE_PROMPT;
use harness_log::ModelRequest;
use isonomic_inference_testkit::{write_script, FakeModelServer};
use isonomic_model_library::Manifest;

struct Open;

impl RamGate for Open {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

fn catalogue() -> Manifest {
    let model = |id: &str, extra: &str| {
        let hash = test_support::fake_sha256(id);
        format!(
            r#"{{"id":"{id}","name":"{id}","file_name":"{id}.gguf","source_url":"https://example.invalid/{id}","sha256":"{hash}","size_bytes":16,"context_length":4096,"capabilities":["chat"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}{extra}}}"#
        )
    };
    Manifest::from_json(&format!(
        r#"{{"default_chat":"plain","models":[{},{}]}}"#,
        model("plain", ""),
        model("thinker", r#","always_reasons":true"#),
    ))
    .unwrap()
}

/// A title, asked with reasoning off as the harness asks one.
fn title(model: &str) -> ModelRequest {
    serde_json::from_value(serde_json::json!({
        "model": model,
        "params": {"max_output_tokens": 64, "reasoning": "off"},
        "system": TITLE_PROMPT,
        "messages": [{"role": "user", "content": [{"type": "text", "text": "Plan a day in Lisbon"}]}]
    }))
    .unwrap()
}

/// Wait until the server has `n` chat requests; the limit only ends a test
/// that already failed.
async fn asked(server: &FakeModelServer, n: usize) -> Vec<serde_json::Value> {
    let wait = async {
        loop {
            let sent = server.requests_to("POST /v1/chat/completions");
            if sent.len() >= n {
                return sent;
            }
            tokio::task::yield_now().await;
        }
    };
    let sent = tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("the request reaches the server");
    sent.iter()
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_title_on_a_model_that_always_reasons_carries_no_reasoning_choice() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("plain.gguf"), [0u8; 16]).unwrap();
    std::fs::write(models.join("thinker.gguf"), [0u8; 16]).unwrap();
    let server = FakeModelServer::start().await;
    let port = server.port();
    let program = write_script(dir.path(), "stand-in", "#!/bin/sh\nexec /bin/sleep 3600\n");
    let gateway = Gateway::new(catalogue(), models, Some(program), Arc::new(Open), false)
        .with_reasoning_policy(ReasoningPolicy::PerRequest)
        .with_configure(Box::new(move |config| {
            config.port = Some(port);
            // The stand-in logs no listening line; the fake server answers for it.
            config.wait_for_listening_line = false;
            config.idle_unload = None;
            config.probe_interval = Duration::from_millis(20);
        }));
    let model = GatewayModel::new(Arc::new(gateway));

    // An ordinary model's title goes out with reasoning off.
    let _plain = model.stream(title("plain"), CancelToken::default());
    let sent = asked(&server, 1).await;
    assert_eq!(sent[0]["model"], "plain");
    assert_eq!(
        sent[0]["chat_template_kwargs"],
        serde_json::json!({"enable_thinking": false})
    );

    // That of a model that always reasons goes out with no choice, so it
    // is not refused, and its reply is cleaned of thinking.
    let _thinker = model.stream(title("thinker"), CancelToken::default());
    let sent = asked(&server, 2).await;
    assert_eq!(sent[1]["model"], "thinker");
    assert!(sent[1].get("chat_template_kwargs").is_none(), "{}", sent[1]);
}
