// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Made-up Capsules with the backup served over them, in the made-up
//! accounts of `backup::openers::stand_in`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use backup::openers::stand_in::{Account, Shared};
use backup::{BackupService, BoxFuture, Options, Pause, Still};
use broker::Backup as _;
use capsule_core::{CapsulePaths, ManualClock};
use isonomic_proto::backup::{BackUpNow, Configure, Destination, Restore, Snapshot};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use rusqlite::Connection;
use tokio::sync::{Notify, Semaphore};

/// When every made-up computer's clock says it is.
pub const NOW: u64 = 1_800_000_000;

/// Stops nothing, but can hold a save at its pause and counts resumes.
pub struct Held {
    pub paused: Notify,
    pub go: Semaphore,
    pub hold: AtomicBool,
    pub resumed: AtomicU32,
}

impl Default for Held {
    fn default() -> Self {
        Self {
            paused: Notify::new(),
            go: Semaphore::new(0),
            hold: Default::default(),
            resumed: Default::default(),
        }
    }
}

impl Pause for Held {
    fn still(&self, work: Still) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            if self.hold.load(Ordering::SeqCst) {
                self.paused.notify_one();
                self.go.acquire().await.unwrap().forget();
            }
            tokio::task::spawn_blocking(work).await.unwrap();
            self.resumed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
}

/// A made-up Capsule with the backup served over it.
pub struct Computer {
    pub paths: CapsulePaths,
    pub service: BackupService,
    pub pause: Arc<Held>,
    pub vault: Arc<dyn vault::Vault>,
}

/// A computer with no account: it opens only its own backups.
pub fn computer(root: &Path) -> Computer {
    computer_with(root, Arc::new(vault::MemoryVault::default()), None)
}

/// A computer in `book`, its key from `seed`.
pub fn in_account(root: &Path, book: &Shared, seed: u8) -> Computer {
    let account = Account {
        book: Arc::clone(book),
        seed,
    };
    let vault: Arc<dyn vault::Vault> = Arc::new(vault::MemoryVault::default());
    computer_with(root, vault, Some(Arc::new(account)))
}

/// With the key store `vault`: the computer's own, kept across a restart.
pub fn computer_with(
    root: &Path,
    vault: Arc<dyn vault::Vault>,
    account: Option<Arc<dyn backup::Account>>,
) -> Computer {
    let paths = CapsulePaths::new(root);
    let capsule_id = capsule_core::format::open(&paths, "0.9.0")
        .unwrap()
        .capsule_id;
    drop(registry::Store::open(&paths.registry_db()).unwrap());
    let pause = Arc::new(Held::default());
    let service = BackupService::new(Options {
        paths: paths.clone(),
        capsule_id,
        engine: "0.9.0".into(),
        vault: Arc::clone(&vault),
        account,
        pause: Arc::clone(&pause) as Arc<dyn Pause>,
        clock: Arc::new(ManualClock::at(i64::try_from(NOW).unwrap())),
        cloud: None,
        remote: Arc::new(|| true),
    });
    Computer {
        paths,
        service,
        pause,
        vault,
    }
}

pub fn sessions(paths: &CapsulePaths) -> i64 {
    let conn = Connection::open(paths.registry_db()).unwrap();
    conn.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap()
}

pub fn refused(answer: Result<impl std::fmt::Debug, WireError>, code: ErrorCode) -> WireError {
    let error = answer.expect_err("refused");
    assert_eq!(error.code, code, "{error:?}");
    error
}

/// A folder to back up to, made.
pub fn disk(dir: &Path) -> PathBuf {
    let folder = dir.join("disk");
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

impl Computer {
    pub async fn call(&self, call: Call) -> Result<Reply, WireError> {
        self.service.call(call).await
    }

    pub fn session(&self, id: &str) {
        let conn = Connection::open(self.paths.registry_db()).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, app, meta) VALUES (?1, 'chat', '{}')",
            [id],
        )
        .unwrap();
    }

    pub async fn to(&self, folder: &Path) {
        let change = Configure {
            destination: Some(Destination::Folder {
                path: folder.display().to_string(),
            }),
            ..Configure::default()
        };
        self.call(Call::BackupConfigure(change)).await.unwrap();
    }

    pub async fn now(&self, after: Option<u64>) -> Result<u64, WireError> {
        match self.call(Call::BackupNow(BackUpNow { after })).await? {
            Reply::Snapshot(s) => Ok(s.number),
            other => panic!("{other:?}"),
        }
    }

    /// The last snapshot saved from here.
    pub fn last(&self) -> Snapshot {
        self.service.state().last.unwrap()
    }

    /// A restore of `snapshot` from `folder`.
    pub fn restore(folder: &Path, snapshot: &Snapshot) -> Restore {
        Restore::of(
            &Destination::Folder {
                path: folder.display().to_string(),
            },
            snapshot,
        )
        .unwrap()
    }
}
