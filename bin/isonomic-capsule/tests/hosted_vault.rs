// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backup calls against a hosted test Cloud Vault, through the
//! engine's own client: `backup::Cloud` over `cloud_vault::Http`, as a test
//! build wires it. The account's first computer chooses Vault, which the
//! owner phone wallet (a stand-in) finds for it, and saves a Capsule
//! holding a file whose pack is over 3 MiB, so the pack goes by link; the
//! snapshot is listed there, and the wallet is linked to it. Then that
//! computer is lost: a fresh one the wallet lets into the account finds the
//! backup with the wallet, restores it, the file comes back whole, and,
//! started again as that Capsule, it saves there in turn. Another Capsule
//! of the account then saves a backup of its own beside it. Built with `test-sign-in`, like the engine's other
//! hosted tests. Runs only when `ISONOMIC_TEST_VAULT_URL` (the Vault's web
//! address, without `/vault`) and `ISONOMIC_TEST_VAULT_KEY` name such a
//! Vault, with a made-up wallet no run used before, so each run opens a new
//! test account.

use std::path::Path;
use std::sync::Arc;

use backup::openers::stand_in::{self, Account, Shared};
use backup::{BackupService, Cloud, NoPause, Options};
use broker::Backup as _;
use capsule_core::{CapsulePaths, ManualClock};
use cloud_vault::keys::{random, sha256};
use cloud_vault::Http;
use isonomic_proto::backup::{
    BackUpNow, Configure, Destination, ListSnapshots, Restore, Snapshot, WalletLink,
};
use isonomic_proto::{Call, Reply};

const URL: &str = "ISONOMIC_TEST_VAULT_URL";
const KEY: &str = "ISONOMIC_TEST_VAULT_KEY";

/// Over the 3 MiB a request to Vault carries, so its pack goes by link.
const BIG: usize = 5 << 20;
/// Where the big file sits in the Capsule.
const BIG_PATH: &str = "blobs/hosted-vault-check";

/// `len` bytes that do not compress, so the pack is as large as the file.
fn noise(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 32);
    let mut block = sha256(b"hosted vault check");
    while out.len() < len {
        block = sha256(&block);
        out.extend_from_slice(&block);
    }
    out.truncate(len);
    out
}

/// Computer `seed` of `book`, with its Capsule at `root` and its key store
/// `keys`, reaching the hosted Vault.
fn computer(
    (root, keys): (&Path, &Arc<dyn vault::Vault>),
    book: &Shared,
    seed: u8,
    (url, key): (&str, &str),
) -> BackupService {
    let paths = CapsulePaths::new(root);
    let capsule_id = capsule_core::format::open(&paths, "0.9.0")
        .unwrap()
        .capsule_id;
    drop(registry::Store::open(&paths.registry_db()).unwrap());
    let keys = Arc::clone(keys);
    let endpoint = Arc::new(Http::new(url, key));
    let cloud = Cloud::new(endpoint, Arc::clone(&keys), &capsule_id);
    BackupService::new(Options {
        paths,
        capsule_id,
        engine: "0.9.0".into(),
        vault: keys,
        account: Some(Arc::new(Account {
            book: Arc::clone(book),
            seed,
        })),
        pause: Arc::new(NoPause),
        clock: Arc::new(ManualClock::at(1_800_000_000)),
        cloud: Some(Arc::new(cloud)),
        remote: Arc::new(|| true),
    })
}

async fn listed(service: &BackupService) -> Vec<Snapshot> {
    let list = ListSnapshots {
        folder: None,
        vault: true,
    };
    match service.call(Call::BackupSnapshots(list)).await.unwrap() {
        Reply::Snapshots(s) => s.items,
        other => panic!("{other:?}"),
    }
}

async fn save(service: &BackupService) -> Snapshot {
    let now = Call::BackupNow(BackUpNow { after: None });
    match service.call(now).await.unwrap() {
        Reply::Snapshot(s) => s,
        other => panic!("{other:?}"),
    }
}

async fn to_vault(service: &BackupService) {
    let to_vault = Configure {
        destination: Some(Destination::Vault {}),
        ..Configure::default()
    };
    service.call(Call::BackupConfigure(to_vault)).await.unwrap();
    assert_eq!(service.state().destination, Some(Destination::Vault {}));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_computer_the_wallet_lets_in_restores_a_big_save_and_saves() {
    let (Ok(url), Ok(key)) = (std::env::var(URL), std::env::var(KEY)) else {
        println!("hosted_vault: skipped, {URL} and {KEY} are not set");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (one_root, new_root) = (dir.path().join("one"), dir.path().join("new"));
    let vault = (url.as_str(), key.as_str());
    // An account of one computer, owned by a wallet made up for this run.
    let book = stand_in::account(true, vec![(1, 0)]);
    book.lock().unwrap().owner = *random().expect("a random wallet");

    let one = computer((&one_root, &keys()), &book, 1, vault);
    let big = noise(BIG);
    let at = one_root.join(BIG_PATH);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, &big).unwrap();
    to_vault(&one).await;
    let saved = save(&one).await;
    assert!(saved.bytes > BIG as u64, "{saved:?}");
    assert_eq!(listed(&one).await, vec![saved.clone()]);
    one.call(Call::BackupWalletLink(WalletLink {}))
        .await
        .unwrap();
    drop(one);

    // The first computer is lost, still in the key log; the wallet lets a
    // fresh one in.
    stand_in::join_by_wallet(&book, 3);
    let new_keys = keys();
    let new = computer((&new_root, &new_keys), &book, 3, vault);
    assert_eq!(listed(&new).await, vec![saved.clone()]);
    let restore = Restore {
        wallet: true,
        ..Restore::of(&Destination::Vault {}, &saved).unwrap()
    };
    let Reply::RestoreReady(ready) = new.call(Call::BackupRestore(restore)).await.unwrap() else {
        panic!("a restore")
    };
    assert_eq!(ready.snapshot, saved);
    assert!(new.state().restore.is_some());
    // Fetched whole, waiting to go in place at the next start.
    let fetched = std::fs::read(new_root.join("restore/files").join(BIG_PATH)).unwrap();
    assert!(fetched == big, "the big file came back changed");

    // Started again, it is the restored Capsule, and saves there in turn.
    drop(new);
    let paths = CapsulePaths::new(&new_root);
    backup::apply_at_start(&paths, "restored")
        .unwrap()
        .expect("put in place");
    assert_eq!(std::fs::read(new_root.join(BIG_PATH)).unwrap(), big);
    let new = computer((&new_root, &new_keys), &book, 3, vault);
    to_vault(&new).await;
    let again = save(&new).await;
    assert_eq!(
        again.backup, saved.backup,
        "it goes on with the restored backup"
    );
    assert!(listed(&new).await.contains(&again));

    // Another Capsule of the account, on the same computer, has a backup of
    // its own there beside it.
    let other_root = dir.path().join("other");
    let other = computer((&other_root, &new_keys), &book, 3, vault);
    to_vault(&other).await;
    let its = save(&other).await;
    assert_ne!(its.backup, again.backup);
    let both = listed(&other).await;
    assert!(both.contains(&its) && both.contains(&again), "{both:?}");
}

fn keys() -> Arc<dyn vault::Vault> {
    Arc::new(vault::MemoryVault::default())
}
