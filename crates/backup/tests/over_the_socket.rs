// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backup over the window's socket, with the SDK's client: a save that
//! takes long leaves the connection free, and its progress reaches the
//! shell as `backup_change` events.

use std::sync::Arc;

use backup::{BackupService, BoxFuture, NoSeal, Options, Pause, Still};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use isonomic_client::{unix_connector, Client, ClientError, Options as ClientOptions};
use isonomic_proto::backup::Work;
use isonomic_proto::ErrorCode;
use registry::GrantStore;
use tokio::sync::{Notify, Semaphore};

/// Holds the save at its pause until told to go.
struct Gate {
    paused: Notify,
    go: Semaphore,
}

impl Pause for Gate {
    fn still(&self, work: Still) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.paused.notify_one();
            self.go.acquire().await.unwrap().forget();
            tokio::task::spawn_blocking(work).await.unwrap();
            Ok(())
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_save_leaves_the_connection_free_and_its_changes_reach_the_shell() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path().join("capsule"));
    paths.create_dirs().unwrap();
    let capsule_id = capsule_core::format::open(&paths, "0.9.0")
        .unwrap()
        .capsule_id;
    let gate = Arc::new(Gate {
        paused: Notify::new(),
        go: Semaphore::new(0),
    });
    let backup = BackupService::new(Options {
        paths: paths.clone(),
        capsule_id,
        engine: "0.9.0".into(),
        vault: Arc::new(vault::MemoryVault::default()),
        seal: Arc::new(NoSeal),
        pause: Arc::clone(&gate) as Arc<dyn Pause>,
        clock: Arc::new(SystemClock),
        cloud: None,
        remote: Arc::new(|| true),
    });
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([1; 32]),
    ));
    let services = Services {
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(backup),
        wallet: Arc::new(broker::NoWallet),
    };
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    tokio::spawn(broker::serve(bound, system, Arc::new(services)));
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        ClientOptions::new("test"),
    );
    let calls = shell.backup();

    let folder = dir.path().join("disk");
    std::fs::create_dir_all(&folder).unwrap();
    let set = calls
        .set_folder(folder.display().to_string())
        .await
        .unwrap();
    assert!(set.destination.is_some());
    let relative = calls.set_folder("disk").await;
    match relative {
        Err(ClientError::Engine(e)) => assert_eq!(e.code, ErrorCode::BadRequest),
        other => panic!("{other:?}"),
    }

    let mut changes = calls.changes();
    let paused = gate.paused.notified();
    let saving = {
        let calls = shell.backup();
        tokio::spawn(async move { calls.now(None).await })
    };
    paused.await;
    // The same connection answers meanwhile.
    let state = calls.get().await.unwrap();
    assert_eq!(state.running.unwrap().what, Work::Saving);
    let seen = changes
        .wait_for(|b| b.as_ref().is_some_and(|b| b.running.is_some()))
        .await
        .unwrap()
        .clone();
    assert_eq!(seen.unwrap().running.unwrap().what, Work::Saving);

    gate.go.add_permits(1);
    let saved = saving.await.unwrap().unwrap();
    assert_eq!(saved.number, 1);
    let done = changes
        .wait_for(|b| {
            b.as_ref()
                .is_some_and(|b| b.last.is_some() && b.running.is_none())
        })
        .await
        .unwrap()
        .clone();
    assert_eq!(done.unwrap().last.unwrap().number, 1);
}
