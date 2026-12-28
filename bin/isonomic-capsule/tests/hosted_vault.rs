// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backup calls against a hosted test Cloud Vault, through the
//! engine's own client: `backup::Cloud` over `cloud_vault::Http`, as a test
//! build wires it. One computer chooses Vault and saves a Capsule holding a
//! file whose pack is over 3 MiB, so the pack goes by link; the snapshot is
//! listed there, and the owner phone wallet (a stand-in) is linked to it. A
//! new computer of the account with the same recovery kit lists it,
//! restores it with the wallet's signature, and the file comes back whole. Built with `test-sign-in`,
//! like the engine's other hosted tests. Runs only when
//! `ISONOMIC_TEST_VAULT_URL` (the Vault's web address, without `/vault`) and
//! `ISONOMIC_TEST_VAULT_KEY` name such a Vault, with a made-up kit no run used before, so each run opens a new
//! test account.

use std::path::Path;
use std::sync::Arc;

use backup::openers::stand_in::{self, Account, Shared};
use backup::{BackupService, Cloud, NoPause, Options, Seal};
use broker::Backup as _;
use capsule_core::{CapsulePaths, ManualClock};
use cloud_vault::keys::{random, sha256};
use cloud_vault::Http;
use isonomic_proto::backup::{
    BackUpNow, Configure, Destination, ListSnapshots, Restore, Snapshot, WalletLink,
};
use isonomic_proto::{Call, Reply};
use zeroize::Zeroizing;

const URL: &str = "ISONOMIC_TEST_VAULT_URL";
const KEY: &str = "ISONOMIC_TEST_VAULT_KEY";

/// Over the 3 MiB a request to Vault carries, so its pack goes by link.
const BIG: usize = 5 << 20;
/// Where the big file sits in the Capsule.
const BIG_PATH: &str = "blobs/hosted-vault-check";

/// The person's recovery kit, the same on both computers: made up for this
/// run.
struct Kit {
    fingerprint: String,
    secret: Zeroizing<[u8; 32]>,
}

impl Kit {
    fn fresh() -> Arc<Self> {
        let secret = random().expect("a random kit");
        let fingerprint = sha256(&secret[..])[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Arc::new(Self {
            fingerprint,
            secret,
        })
    }
}

impl Seal for Kit {
    fn current(&self) -> Option<(String, Zeroizing<[u8; 32]>)> {
        Some((self.fingerprint.clone(), self.secret.clone()))
    }
    fn of(&self, kit: &str) -> Option<Zeroizing<[u8; 32]>> {
        (kit == self.fingerprint).then(|| self.secret.clone())
    }
}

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

/// Computer `seed` of `book`, with its own Capsule and key store, reaching
/// the hosted Vault.
fn computer(
    root: &Path,
    book: &Shared,
    seed: u8,
    (kit, url, key): (&Arc<Kit>, &str, &str),
) -> BackupService {
    let paths = CapsulePaths::new(root);
    let capsule_id = capsule_core::format::open(&paths, "0.9.0")
        .unwrap()
        .capsule_id;
    drop(registry::Store::open(&paths.registry_db()).unwrap());
    let keys: Arc<dyn vault::Vault> = Arc::new(vault::MemoryVault::default());
    let seal: Arc<dyn Seal> = kit.clone();
    let endpoint = Arc::new(Http::new(url, key));
    let cloud = Cloud::new(endpoint, Arc::clone(&keys), seal, &capsule_id);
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

#[tokio::test(flavor = "multi_thread")]
async fn a_save_with_a_big_pack_is_listed_and_restored_on_a_new_computer() {
    let (Ok(url), Ok(key)) = (std::env::var(URL), std::env::var(KEY)) else {
        println!("hosted_vault: skipped, {URL} and {KEY} are not set");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let kit = Kit::fresh();
    let (one_root, new_root) = (dir.path().join("one"), dir.path().join("new"));

    let vault = (&kit, url.as_str(), key.as_str());
    // The first computer made the account; the new one joined it today.
    let book = stand_in::account(true, vec![(1, 0, 1_700_000_000), (2, 3, 1_800_000_000)]);
    let one = computer(&one_root, &book, 1, vault);
    let big = noise(BIG);
    let at = one_root.join(BIG_PATH);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, &big).unwrap();

    let to_vault = Configure {
        destination: Some(Destination::Vault {}),
        ..Configure::default()
    };
    one.call(Call::BackupConfigure(to_vault)).await.unwrap();
    assert_eq!(one.state().destination, Some(Destination::Vault {}));
    let Reply::Snapshot(saved) = one
        .call(Call::BackupNow(BackUpNow { after: None }))
        .await
        .unwrap()
    else {
        panic!("a snapshot")
    };
    assert!(saved.bytes > BIG as u64, "{saved:?}");
    assert_eq!(listed(&one).await, vec![saved.clone()]);
    let link = Call::BackupWalletLink(WalletLink {});
    one.call(link).await.unwrap();

    let new = computer(&new_root, &book, 2, vault);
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
}
