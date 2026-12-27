// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A stopped reply lets go of its slot before the next reply is sent: the
//! stop drops its request at once (not at its next token), and the next
//! reply waits about one token gap for the model server to free the slot
//! that holds the conversation. A reply with no stop before it never waits.
//! Against the fake model server and a stand-in worker program. The time
//! since the stop is read from a manual clock the test moves, both by the
//! gateway (whether a stop was recent) and by the reply (how long it
//! waits), so neither depends on how fast the machine is.

use std::sync::Arc;
use std::time::{Duration, Instant};

use capsule_core::ManualClock;

use agents::settle::MOST;
use agents::GatewayModel;
use capsule_core::{RamDenial, RamGate};
use gateway::Gateway;
use harness_core::future::BoxStream;
use harness_core::ErrorInfo;
use harness_host::{CancelToken, ModelClient};
use harness_log::{ModelEvent, ModelRequest};
use isonomic_inference_testkit::{write_script, FakeModelServer};
use isonomic_model_library::Manifest;

struct Open;

impl RamGate for Open {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

type Events = BoxStream<'static, Result<ModelEvent, ErrorInfo>>;

/// The engine's log lines after the line `marker`.
async fn logged_after(marker: &str) -> Vec<String> {
    let mut log = Vec::new();
    test_support::bound::until("the log to be read", || {
        log = capsule_core::log::tail();
        log.iter().any(|l| l == marker)
    })
    .await;
    let at = log.iter().rposition(|l| l == marker).unwrap();
    log.split_off(at + 1)
}

/// How long the log says a reply waited for the stopped reply's slot.
fn waits(log: &[String]) -> Vec<Duration> {
    log.iter()
        .filter_map(|l| {
            l.strip_prefix("reply: waited ")?
                .split(' ')
                .next()?
                .parse()
                .ok()
        })
        .map(Duration::from_millis)
        .collect()
}

async fn next(stream: &mut Events) -> Option<Result<ModelEvent, ErrorInfo>> {
    std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await
}

fn reply() -> ModelRequest {
    serde_json::from_value(serde_json::json!({
        "model": "local:default",
        "params": {"max_output_tokens": 256, "reasoning": "off"},
        "system": "You are a helpful assistant.",
        "messages": [{"role": "user", "content": [{"type": "text", "text": "Plan a day in Lisbon"}]}]
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_drops_the_reply_at_once_and_the_next_reply_waits_for_its_slot() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("small.gguf"), [0u8; 16]).unwrap();
    let hash = "0".repeat(64);
    let catalogue = Manifest::from_json(&format!(
        r#"{{"default_chat":"chat-small","models":[{{"id":"chat-small","name":"Chat small","file_name":"small.gguf","source_url":"https://example.invalid/small.gguf","sha256":"{hash}","size_bytes":16,"context_length":4096,"capabilities":["chat"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}}}]}}"#
    ))
    .unwrap();
    let server = FakeModelServer::start().await;
    let port = server.port();
    let program = write_script(dir.path(), "stand-in", "#!/bin/sh\nexec /bin/sleep 3600\n");
    let clock = Arc::new(ManualClock::at(1_000));
    let gateway = Arc::new(
        Gateway::new(catalogue, models, Some(program), Arc::new(Open), false)
            .with_stop_clock(clock.clone())
            .with_configure(Box::new(move |config| {
                config.port = Some(port);
                // The stand-in logs no listening line; the fake server answers for it.
                config.wait_for_listening_line = false;
                config.idle_unload = None;
                config.probe_interval = Duration::from_millis(20);
            })),
    );
    let model = GatewayModel::new(Arc::clone(&gateway)).with_settle_clock(clock.clone());

    // A reply with no stop before it is sent at once (the worker starts).
    let mut warm = model.stream(reply(), CancelToken::default());
    while let Some(item) = tokio::time::timeout(Duration::from_secs(30), next(&mut warm))
        .await
        .expect("the first reply")
    {
        item.unwrap();
    }

    // The person stops a reply while it is being written.
    server.hold_stream_after_first_event();
    let cancel = CancelToken::default();
    let mut stopped = model.stream(reply(), cancel.clone());
    let first = tokio::time::timeout(Duration::from_secs(5), next(&mut stopped))
        .await
        .expect("its first words")
        .unwrap();
    assert!(matches!(first, Ok(ModelEvent::Text(_))), "{first:?}");
    cancel.cancel();
    gateway.reply_stopped();
    let ended = tokio::time::timeout(Duration::from_secs(1), next(&mut stopped))
        .await
        .expect("the stopped reply lets go at once, not at its next token");
    assert!(ended.is_none(), "{ended:?}");
    server.release_stream();

    // The next reply (a continue) waits for the stopped reply's slot.
    capsule_core::log::line("test: the continue");
    let started = Instant::now();
    let mut after = model.stream(reply(), CancelToken::default());
    tokio::time::timeout(Duration::from_secs(5), next(&mut after))
        .await
        .expect("the next reply")
        .unwrap()
        .unwrap();
    // No time passed on the clock since the stop: the whole wait, which
    // the reply then sleeps through.
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(100), "it waited {waited:?}");
    let log = logged_after("test: the continue").await;
    let wait = waits(&log);
    assert_eq!(wait.len(), 1, "{log:?}");
    assert!(wait[0] >= Duration::from_millis(100), "{log:?}");
    assert!(wait[0] <= MOST, "{log:?}");
    assert!(
        waited >= wait[0],
        "it waited {waited:?}, the log says {log:?}"
    );

    // Long after a stop (a second on the clock, past MOST), a reply does
    // not wait.
    clock.advance(1);
    capsule_core::log::line("test: long after the stop");
    let mut later = model.stream(reply(), CancelToken::default());
    test_support::bound::within("the later reply", next(&mut later))
        .await
        .unwrap()
        .unwrap();
    let log = logged_after("test: long after the stop").await;
    assert!(waits(&log).is_empty(), "{log:?}");
    // Still inside the gateway's window: it asked for the slot list.
    assert!(
        log.iter().any(|l| l.starts_with("reply: no slot list")),
        "{log:?}"
    );

    // Past the gateway's window after a stop, a reply does not ask for
    // the stopped reply's slot at all.
    clock.advance(gateway::slots::AFTER_STOP.as_secs() as i64);
    capsule_core::log::line("test: past the stop window");
    let mut last = model.stream(reply(), CancelToken::default());
    test_support::bound::within("the last reply", next(&mut last))
        .await
        .unwrap()
        .unwrap();
    let log = logged_after("test: past the stop window").await;
    let after_stop = [
        "reply: no slot list",
        "reply: the model server's slots",
        "reply: a slot",
    ];
    assert!(
        !log.iter()
            .any(|l| after_stop.iter().any(|p| l.starts_with(p))),
        "{log:?}"
    );
    assert!(waits(&log).is_empty(), "{log:?}");
}
