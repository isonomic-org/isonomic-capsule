// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `connections.catalogue` and `makers.get` as the broker asks them: the
//! built-in entries with facts, each with its maker, and nothing else.

use std::sync::Arc;

use broker::Connections as _;
use connections::catalogue::Catalogue;
use connections::wire::Wire;
use connections::{Connections, Options};
use isonomic_proto::connections::{Availability, ListCatalogue, Server};
use isonomic_proto::makers::GetMaker;
use isonomic_proto::{Call, ErrorCode, Reply};
use vault::MemoryVault;

fn wire(dir: &tempfile::TempDir) -> Wire {
    let vault = Arc::new(MemoryVault::default());
    Wire(Connections::open(dir.path(), vault, Options::default()).unwrap())
}

#[tokio::test]
async fn the_catalogue_lists_each_entry_with_facts_and_its_maker() {
    let dir = tempfile::tempdir().unwrap();
    let wire = wire(&dir);
    let reply = wire
        .call(Call::ConnectionsCatalogue(ListCatalogue {}))
        .await;
    let Ok(Reply::Connectors(listed)) = reply else {
        panic!("connections.catalogue answered {reply:?}");
    };
    let built = Catalogue::builtin();
    assert_eq!(listed.len(), built.facts().keys().count());
    assert_eq!(listed[0].key, "notion");
    for connector in &listed {
        let key = &connector.key;
        let facts = built.facts().of(key).unwrap();
        assert_eq!(connector.facts.about.as_deref(), Some(facts.about.as_str()));
        assert!(matches!(connector.server, Server::Remote { .. }), "{key}");
        assert!(connector.transport.is_some(), "{key}");
        let maker = connector.facts.maker.clone().unwrap();
        let answer = wire
            .call(Call::MakersGet(GetMaker { id: maker.clone() }))
            .await;
        let Ok(Reply::Maker(found)) = answer else {
            panic!("{key}: makers.get {maker} answered {answer:?}");
        };
        assert!(
            found.shows_logo(),
            "{maker}: the makers allowed their logos"
        );
    }
    let notion = &listed[0];
    assert_eq!(notion.availability, Availability::Available);
    let coming = listed.iter().find(|c| c.key == "cloudflare").unwrap();
    let Availability::ComingSoon { reason } = &coming.availability else {
        panic!("cloudflare's new address is not checked yet");
    };
    assert!(reason.contains("not checked"), "{reason}");
    // A server with an address per region sends each; `server` is the
    // first.
    let datadog = listed.iter().find(|c| c.key == "datadog").unwrap();
    assert!(datadog.regions.len() > 1);
    let Server::Remote { url } = &datadog.server else {
        panic!("datadog is remote");
    };
    assert_eq!(url, &datadog.regions[0].url);
    assert!(notion.regions.is_empty());
}

#[tokio::test]
async fn an_unknown_maker_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let get = Call::MakersGet(GetMaker {
        id: "no-such-maker".into(),
    });
    let error = wire(&dir).call(get).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
}
