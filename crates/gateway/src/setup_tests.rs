// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `models.catalogue` over the built-in records, and `models.maker`.

use std::sync::Arc;

use broker::{Models, ModelsAnswer};
use capsule_core::{RamDenial, RamGate};
use isonomic_model_library::Manifest;
use isonomic_proto::models::GetCatalogue;
use isonomic_proto::models::GetMaker;
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use isonomic_provider::ReasoningPolicy;

use crate::{Facts, Gateway};

struct Open;
impl RamGate for Open {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

fn gateway(dir: &std::path::Path) -> Gateway {
    Gateway::new(
        Manifest::builtin(),
        dir.to_path_buf(),
        None,
        Arc::new(Open),
        false,
    )
    .with_reasoning_policy(ReasoningPolicy::PerRequest)
}

async fn reply(gateway: &Gateway, call: Call) -> Result<Reply, WireError> {
    match gateway.answer(None, call).await? {
        ModelsAnswer::Reply(reply) => Ok(reply),
        _ => panic!("not a plain reply"),
    }
}

#[tokio::test]
async fn the_catalogue_lists_every_kind_with_its_facts() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = gateway(dir.path());
    let Reply::Catalogue(listed) = reply(&gateway, Call::ModelsCatalogue(GetCatalogue {}))
        .await
        .unwrap()
    else {
        panic!("not a catalogue")
    };
    assert_eq!(listed.len(), gateway.catalogue().entries().len());
    let count = |kind: &str| {
        listed
            .iter()
            .filter(|e| e.facts.kind.as_deref() == Some(kind))
            .count()
    };
    assert!(count("text") > 0 && count("search") > 0 && count("speech") > 0);
    assert_eq!(
        count("text") + count("search") + count("speech"),
        listed.len()
    );
    for entry in &listed {
        let maker = entry.facts.maker.as_deref().expect(&entry.detail.info.id);
        let Reply::Maker(answer) =
            reply(&gateway, Call::ModelsMaker(GetMaker { id: maker.into() }))
                .await
                .unwrap()
        else {
            panic!("not a maker")
        };
        assert_eq!(answer.id, maker);
    }
}

#[tokio::test]
async fn an_unknown_maker_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let call = || {
        Call::ModelsMaker(GetMaker {
            id: "no-such-lab".into(),
        })
    };
    let error = reply(&gateway(dir.path()), call()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    // Without records every maker is unknown, and entries carry no facts.
    let bare = gateway(dir.path()).with_facts(Facts::none());
    assert_eq!(
        reply(&bare, call()).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert!(bare
        .catalogue_entries()
        .iter()
        .all(|e| e.facts.maker.is_none()));
}

#[tokio::test]
async fn no_app_downloads_a_model_whose_licence_has_limits() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = gateway(dir.path());
    let limited = gateway
        .catalogue()
        .entries()
        .iter()
        .find(|e| !e.meta.license.is_free())
        .expect("a built-in model whose licence has limits")
        .meta
        .id
        .to_string();
    let app = isonomic_proto::Manifest {
        id: "notes".into(),
        name: "Notes".into(),
        version: "0.0.1".into(),
        icon: "note".into(),
        capabilities: isonomic_proto::manifest::Capabilities {
            models: Some(isonomic_proto::manifest::ModelAccess {
                any: true,
                ..Default::default()
            }),
            ..Default::default()
        },
        schemas: vec![],
    };
    let call = Call::ModelsDownload(isonomic_proto::models::DownloadModel { model: limited });
    let Err(error) = gateway.answer(Some(&app), call).await else {
        panic!("an app started the download")
    };
    assert_eq!(error.code, ErrorCode::CapabilityDenied, "{}", error.message);
    assert!(error.message.contains("limits"), "{}", error.message);
}
