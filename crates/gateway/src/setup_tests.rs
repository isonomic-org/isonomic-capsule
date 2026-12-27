// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `models.catalogue` over the built-in records, and `models.maker`.

use std::sync::Arc;

use broker::{Models, ModelsAnswer};
use capsule_core::{RamDenial, RamGate};
use isonomic_model_library::model_catalogue::CatalogueFiles;
use isonomic_model_library::Catalogue as Records;
use isonomic_model_library::Manifest;
use isonomic_proto::models::GetCatalogue;
use isonomic_proto::models::{DownloadModel, GetMaker};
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
    assert_eq!(listed.len(), Manifest::builtin().entries().len());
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
async fn a_model_whose_licence_has_limits_is_neither_offered_nor_downloaded() {
    let builtin = CatalogueFiles::builtin();
    let licences = builtin
        .licences
        .replace(r#""commercial": "yes""#, r#""commercial": "limits""#);
    let files = CatalogueFiles {
        licences: &licences,
        ..builtin
    };
    let facts = Facts::from_records(Records::from_files(files).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let gateway = gateway(dir.path()).with_facts(facts);
    assert!(gateway.catalogue_entries().is_empty());
    let model = Manifest::builtin().default_chat().meta.id.to_string();
    let call = Call::ModelsDownload(DownloadModel {
        model: model.clone(),
    });
    let error = match gateway.answer(None, call).await {
        Err(error) => error,
        Ok(_) => panic!("{model} was downloaded"),
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("limits"), "{}", error.message);
}
