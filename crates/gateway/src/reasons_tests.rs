// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Models that always reason, under an injected reasoning policy: what is
//! listed, picked, downloaded and chatted with. Nothing here depends on
//! the machine the tests run on.

use std::sync::Arc;

use broker::{Models, ModelsAnswer};
use capsule_core::{RamDenial, RamGate};
use isonomic_inference_core::Capability;
use isonomic_llama::ServerMode;
use isonomic_model_library::{Manifest, ModelEntry};
use isonomic_proto::auth::Caller;
use isonomic_proto::models::{DownloadModel, GetCatalogue};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use isonomic_provider::ReasoningPolicy;

use crate::{answers_under, Gateway, CANNOT_ANSWER_HERE};

struct Open;
impl RamGate for Open {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

/// `thinker` (installed) and `thinker-big` (not) always reason; `plain`
/// (installed) does not. `thinker` is the default and the smallest.
fn manifest() -> Manifest {
    let model = |id: &str, size: u64, extra: &str| {
        let hash = test_support::fake_sha256(id);
        format!(
            r#"{{"id":"{id}","name":"{id}","file_name":"{id}.gguf","source_url":"https://example.invalid/{id}","sha256":"{hash}","size_bytes":{size},"context_length":4096,"capabilities":["chat"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}{extra}}}"#
        )
    };
    let reasons = r#","always_reasons":true"#;
    Manifest::from_json(&format!(
        r#"{{"default_chat":"thinker","models":[{},{},{}]}}"#,
        model("thinker", 8, reasons),
        model("plain", 16, ""),
        model("thinker-big", 32, reasons),
    ))
    .unwrap()
}

fn gateway(policy: ReasoningPolicy, slow: bool) -> (tempfile::TempDir, Gateway) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("thinker.gguf"), [0u8; 8]).unwrap();
    std::fs::write(dir.path().join("plain.gguf"), [0u8; 16]).unwrap();
    let gateway = Gateway::new(
        manifest(),
        dir.path().to_path_buf(),
        None,
        Arc::new(Open),
        slow,
    )
    .with_reasoning_policy(policy);
    (dir, gateway)
}

fn id(entry: Option<&ModelEntry>) -> Option<&str> {
    entry.map(|e| e.meta.id.as_str())
}

async fn reply(gateway: &Gateway, call: Call) -> Result<Reply, WireError> {
    match gateway.answer(None, call).await? {
        ModelsAnswer::Reply(reply) => Ok(reply),
        _ => panic!("not a plain reply"),
    }
}

fn download(model: &str) -> Call {
    Call::ModelsDownload(DownloadModel {
        model: model.into(),
    })
}

#[test]
fn a_model_that_always_reasons_answers_only_where_reasoning_may_be_on() {
    let manifest = Manifest::builtin();
    let mut entry = manifest.entries()[0].clone();
    entry.always_reasons = false;
    assert!(answers_under(&entry, ReasoningPolicy::AlwaysOff));
    assert!(answers_under(&entry, ReasoningPolicy::PerRequest));
    entry.always_reasons = true;
    assert!(!answers_under(&entry, ReasoningPolicy::AlwaysOff));
    assert!(answers_under(&entry, ReasoningPolicy::PerRequest));
}

#[tokio::test]
async fn the_catalogue_keeps_an_installed_one_as_not_fitting_and_hides_the_rest() {
    let (_dir, off) = gateway(ReasoningPolicy::AlwaysOff, false);
    let Reply::Catalogue(listed) = reply(&off, Call::ModelsCatalogue(GetCatalogue {}))
        .await
        .unwrap()
    else {
        panic!("not a catalogue")
    };
    let ids: Vec<_> = listed.iter().map(|e| e.detail.info.id.as_str()).collect();
    assert_eq!(ids, ["thinker", "plain"], "not installed, not offered");
    let thinker = &listed[0];
    assert!(!thinker.fits);
    assert_eq!(thinker.fit_reason.as_deref(), Some(CANNOT_ANSWER_HERE));
    assert!(listed[1].fits, "{:?}", listed[1].fit_reason);

    let (_dir, on) = gateway(ReasoningPolicy::PerRequest, false);
    let listed = on.catalogue_entries();
    let ids: Vec<_> = listed.iter().map(|e| e.detail.info.id.as_str()).collect();
    assert_eq!(ids, ["thinker", "plain", "thinker-big"]);
    assert!(listed[0].fits, "{:?}", listed[0].fit_reason);
}

#[test]
fn defaults_and_the_smallest_pass_over_a_model_that_cannot_answer() {
    for slow in [false, true] {
        let (_dir, off) = gateway(ReasoningPolicy::AlwaysOff, slow);
        let catalogue = off.catalogue();
        assert_eq!(id(catalogue.smallest(Capability::Chat)), Some("plain"));
        assert_eq!(id(catalogue.default_for(Capability::Chat)), Some("plain"));
        assert_eq!(catalogue.first_model(slow).meta.id.as_str(), "plain");

        let (_dir, on) = gateway(ReasoningPolicy::PerRequest, slow);
        let catalogue = on.catalogue();
        assert_eq!(id(catalogue.smallest(Capability::Chat)), Some("thinker"));
        assert_eq!(id(catalogue.default_for(Capability::Chat)), Some("thinker"));
        assert_eq!(catalogue.first_model(slow).meta.id.as_str(), "thinker");
    }
}

#[tokio::test]
async fn it_is_not_downloaded_listed_or_chatted_with_where_it_cannot_answer() {
    let (_dir, off) = gateway(ReasoningPolicy::AlwaysOff, false);
    for model in ["thinker-big", "thinker"] {
        let refused = off.answer(None, download(model)).await.err().unwrap();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
        assert!(refused.message.contains(CANNOT_ANSWER_HERE), "{refused:?}");
    }
    let Reply::Models(models) = reply(&off, Call::ModelsList).await.unwrap() else {
        panic!("not a model list")
    };
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["plain"]);
    let chosen = off.choose(Caller::Shell, Some("thinker"), Capability::Chat);
    assert_eq!(chosen.err().unwrap().code, ErrorCode::Unsupported);
    let session = off.check_session_model(None, "thinker").err().unwrap();
    assert_eq!(session.code, ErrorCode::Unsupported);

    // Where reasoning may be on, it is an ordinary model.
    let (_dir, on) = gateway(ReasoningPolicy::PerRequest, false);
    let Reply::Models(models) = reply(&on, Call::ModelsList).await.unwrap() else {
        panic!("not a model list")
    };
    assert_eq!(models.len(), 2);
    let chosen = on.choose(Caller::Shell, Some("thinker"), Capability::Chat);
    assert_eq!(chosen.unwrap().meta.id.as_str(), "thinker");
}

#[tokio::test]
async fn the_worker_of_a_built_in_model_that_always_reasons_is_marked_so() {
    let dir = tempfile::tempdir().unwrap();
    let server = Some(dir.path().join("not-started"));
    let gateway = Gateway::new(
        Manifest::builtin(),
        dir.path().to_path_buf(),
        server,
        Arc::new(Open),
        false,
    )
    .with_reasoning_policy(ReasoningPolicy::PerRequest);
    let entries = gateway.catalogue().entries();
    let reasons = entries.iter().find(|e| e.always_reasons).expect("one");
    let worker = gateway.worker(reasons, ServerMode::Chat).unwrap();
    assert!(worker.always_reasons());
    assert_eq!(worker.reasoning_policy(), ReasoningPolicy::PerRequest);
    let other = entries.iter().find(|e| !e.always_reasons).unwrap();
    let worker = gateway.worker(other, ServerMode::Chat).unwrap();
    assert!(!worker.always_reasons());
}

/// The engine downloads and loads one file per model (`ModelEntry::spec`),
/// so a built-in model split into several files, or made of parts, is not
/// offered until downloads fetch every file; the defaults are one file.
#[test]
fn a_model_of_several_files_waits_and_the_defaults_are_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = Manifest::builtin();
    let several: Vec<_> = manifest
        .entries()
        .iter()
        .filter(|e| e.specs().len() > 1)
        .collect();
    let gateway = Gateway::new(
        manifest.clone(),
        dir.path().to_path_buf(),
        None,
        Arc::new(Open),
        false,
    );
    let catalogue = gateway.catalogue();
    for entry in &several {
        assert!(catalogue.get(entry.meta.id.as_str()).is_none());
    }
    assert!(catalogue.entries().iter().all(|e| e.specs().len() == 1));
    assert_eq!(
        catalogue.entries().len() + several.len(),
        manifest.entries().len()
    );
    let chat = manifest.default_chat().meta.id.as_str();
    assert!(catalogue.get(chat).is_some(), "{chat}");
    for id in manifest
        .default_embeddings()
        .into_iter()
        .map(|e| e.meta.id.as_str())
    {
        assert!(catalogue.get(id).is_some(), "{id}");
    }
}
