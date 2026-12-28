// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The wallet over the engine's sockets, with the SDK's client: an app
//! with the `wallet` capability asks and waits, the window hears of it on
//! its status subscription, approves it, and the app hears it was sent.
//! The connection goes on while the app waits; an app without the
//! capability is refused.

mod support;

use std::sync::Arc;

use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile};
use isonomic_client::{unix_connector, Client, ClientError, Options as ClientOptions};
use isonomic_proto::manifest::{Capabilities, Manifest};
use isonomic_proto::wallet::{WalletAccess, WalletChangeKind};
use isonomic_proto::ErrorCode;
use registry::GrantStore;
use support::*;

fn manifest(name: &str, wallet: bool) -> Manifest {
    Manifest {
        id: format!("com.example.{name}"),
        name: name.into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            wallet: wallet.then(WalletAccess::default),
            ..Default::default()
        },
        schemas: vec![],
    }
}

fn client(socket: std::path::PathBuf) -> Client {
    let runtime = tokio::runtime::Handle::current();
    Client::start(&runtime, unix_connector(socket), ClientOptions::new("test"))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_asks_the_window_approves_and_the_app_hears_it_was_sent() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    paths.create_dirs().unwrap();
    let served = served(Some(built_in()), yes());
    let services = Services {
        apps: Arc::new(Apps::new(
            GrantStore::open(&paths.registry_db()).unwrap(),
            TokenKey::fixed([1; 32]),
        )),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(served.wire),
    };
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    tokio::spawn(broker::serve(bound, system, Arc::new(services)));

    let shell = client(paths.window_socket());
    let shop = shell.grant(manifest("shop", true)).await.unwrap();
    let plain = shell.grant(manifest("plain", false)).await.unwrap();
    let apps = client(paths.engine_socket());
    let (shop, plain) = (apps.scoped(shop), apps.scoped(plain));

    let window = shell.wallet();
    let mut changes = window.changes();
    let asked = shop.wallet().request(send("1").calls, "Pay").await.unwrap();
    let heard = changes
        .wait_for(|c| {
            c.as_ref()
                .is_some_and(|c| c.what == WalletChangeKind::RequestWaiting)
        })
        .await
        .unwrap()
        .clone()
        .unwrap();
    assert_eq!(heard.request.as_deref(), Some(asked.as_str()));

    let waiting = {
        let shop = shop.wallet();
        let asked = asked.clone();
        tokio::spawn(async move { shop.result(asked).await })
    };
    // The app's connection answers meanwhile; another app is refused.
    let refused = plain.wallet().request(send("1").calls, "Pay").await;
    match refused {
        Err(ClientError::Engine(e)) => assert_eq!(e.code, ErrorCode::CapabilityDenied),
        other => panic!("{other:?}"),
    }
    let sheet = window.pending().await.unwrap();
    assert_eq!(sheet.len(), 1);
    assert_eq!(
        sheet[0].app.as_ref().map(|a| a.as_str()),
        Some("com.example.shop")
    );

    let sent = window.approve(asked).await.unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), sent);
    let activity = window.activity().await.unwrap();
    assert_eq!(activity[0].operation, sent.operation);
}
