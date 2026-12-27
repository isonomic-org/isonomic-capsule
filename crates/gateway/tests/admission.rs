// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Admission of model workers under the reservation ledger: two cold
//! starts at once cannot both pass on memory only one of them can have,
//! and a reservation ends when its worker is ready or its start failed.
//! Hermetic: a fixed memory reading, a fake model server and stand-in
//! worker programs.

use std::sync::Arc;
use std::time::Duration;

use capsule_core::{FixedHardware, Hardware, Pressure, Profile, ProfileRamGate};
use gateway::Gateway;
use isonomic_inference_testkit::{write_script, FakeModelServer};
use isonomic_model_library::Manifest;
use isonomic_proto::auth::Caller;
use isonomic_proto::models::{Message, ModelState, StreamRequest};
use isonomic_proto::ErrorCode;
use test_support::bound::until;

const MIB: u64 = 1 << 20;

/// Waits like a server.
const SLEEPER: &str = "#!/bin/sh\nexec /bin/sleep 3600\n";

/// Runs until a file named after it appears, then fails.
const FAILS_WHEN_TOLD: &str =
    "#!/bin/sh\nwhile [ ! -e \"$0.fail\" ]; do /bin/sleep 0.02; done\nexit 1\n";

const BIG: u64 = 32;
const SMALL: u64 = 16;

fn catalogue_json() -> String {
    let model = |id: &str, file: &str, size: u64, can: &str| {
        let hash = test_support::fake_sha256(id);
        format!(
            r#"{{"id":"{id}","name":"{id}","file_name":"{file}","source_url":"https://example.invalid/{file}","sha256":"{hash}","size_bytes":{size},"context_length":4096,"capabilities":["{can}"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}}}"#
        )
    };
    format!(
        r#"{{"default_chat":"chat-big","default_embeddings":"embed","models":[{},{},{}]}}"#,
        model("chat-big", "big.gguf", BIG, "chat"),
        model("chat-small", "small.gguf", SMALL, "chat"),
        model("embed", "embed.gguf", 8, "embeddings"),
    )
}

/// What a model of `size` is reserved while it starts: the running
/// estimate (its file, a fifth more, and half a gibibyte).
fn running(size: u64) -> u64 {
    size + size / 5 + 512 * MIB
}

struct Rig {
    dir: tempfile::TempDir,
    server: FakeModelServer,
    gateway: Arc<Gateway>,
    program: std::path::PathBuf,
}

/// A gateway on a machine with `free` bytes to give, its workers run by
/// `script` and answered for by the fake server.
async fn rig(free: u64, script: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("big.gguf"), vec![0u8; BIG as usize]).unwrap();
    std::fs::write(models.join("small.gguf"), vec![0u8; SMALL as usize]).unwrap();
    let server = FakeModelServer::start().await;
    let port = server.port();
    let program = write_script(dir.path(), "stand-in", script);
    let hardware = FixedHardware(Hardware {
        total_memory_bytes: 64 << 30,
        available_memory_bytes: free,
        pressure: Pressure::Normal,
    });
    let gate = Arc::new(ProfileRamGate::new(Profile::High, Arc::new(hardware)));
    let manifest = Manifest::from_json(&catalogue_json()).unwrap();
    let gateway = Gateway::new(manifest, models, Some(program.clone()), gate, false)
        .with_configure(Box::new(move |config| {
            config.port = Some(port);
            // The stand-in logs no listening line; the fake server answers for it.
            config.wait_for_listening_line = false;
            config.idle_unload = None;
            config.probe_interval = Duration::from_millis(20);
        }));
    Rig {
        dir,
        server,
        gateway: Arc::new(gateway),
        program,
    }
}

fn hello(model: &str) -> StreamRequest {
    StreamRequest {
        project: None,
        model: Some(model.into()),
        messages: vec![Message::user("hello")],
        ..Default::default()
    }
}

impl Rig {
    fn state(&self, model: &str) -> ModelState {
        let entry = self.gateway.catalogue().get(model).unwrap();
        self.gateway.state(entry)
    }

    /// Begin a stream on `model` in the background.
    fn open(&self, model: &'static str) -> tokio::task::JoinHandle<Result<(), ErrorCode>> {
        let gateway = Arc::clone(&self.gateway);
        tokio::spawn(async move {
            match gateway.chat(Caller::Shell, hello(model)).await {
                Ok(_) => Ok(()),
                Err(e) => Err(e.code),
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_cold_starts_at_once_do_not_both_pass() {
    // Either model fits in 800 MiB; both at once do not.
    let rig = rig(800 * MIB, SLEEPER).await;
    let ledger = Arc::clone(rig.gateway.ledger());
    rig.server.set_hung(true);

    let big = rig.open("chat-big");
    // Its room is reserved before its worker is made, so wait for both.
    until("the first model to be starting", || {
        ledger.reserved_bytes() > 0 && rig.state("chat-big") == ModelState::Starting
    })
    .await;
    assert_eq!(ledger.reserved_bytes(), running(BIG));

    // The second cold start is refused with the numbers, and no worker is
    // made to thrash beside the first.
    let refused = rig
        .gateway
        .chat(Caller::Shell, hello("chat-small"))
        .await
        .err()
        .expect("the second start was admitted");
    assert_eq!(refused.code, ErrorCode::InsufficientMemory);
    let memory = refused.memory.expect("the gate's numbers");
    assert_eq!(memory.required_bytes, running(SMALL));
    assert_eq!(memory.available_bytes, 800 * MIB - running(BIG));
    assert!(
        memory.reason.contains("still starting"),
        "{}",
        memory.reason
    );
    assert_eq!(rig.state("chat-small"), ModelState::Stopped);
    // Another request for the model that is starting is not held against
    // its own reservation.
    let again = rig.open("chat-big");

    // Ready: the reservation ends, and the second model is admitted.
    rig.server.set_hung(false);
    assert_eq!(big.await.unwrap(), Ok(()));
    assert_eq!(again.await.unwrap(), Ok(()));
    assert_eq!(rig.state("chat-big"), ModelState::Ready);
    assert_eq!(ledger.reserved_bytes(), 0);
    rig.gateway
        .chat(Caller::Shell, hello("chat-small"))
        .await
        .map(|_| ())
        .expect("admitted once the first had loaded");
    assert_eq!(ledger.reserved_bytes(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_start_gives_its_reservation_back() {
    let rig = rig(800 * MIB, FAILS_WHEN_TOLD).await;
    let ledger = Arc::clone(rig.gateway.ledger());
    rig.server.set_hung(true);

    let big = rig.open("chat-big");
    until("the model to be starting", || ledger.reserved_bytes() > 0).await;
    assert!(ledger.check("chat-small", SMALL, running(SMALL)).is_err());

    // The worker dies before it is ready.
    let mut told = rig.program.clone().into_os_string();
    told.push(".fail");
    std::fs::write(&told, b"").unwrap();
    assert_eq!(big.await.unwrap(), Err(ErrorCode::ModelUnavailable));
    assert_eq!(rig.state("chat-big"), ModelState::Stopped);
    assert_eq!(ledger.reserved_bytes(), 0);
    assert!(ledger.check("chat-small", SMALL, running(SMALL)).is_ok());
    drop(rig.dir);
}
