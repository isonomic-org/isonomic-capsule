// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Made-up Capsules with the backup served over them, and made-up accounts
//! of several computers with a phone wallet that signs as scripted.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use backup::openers::{Computer as Member, Member as Place, Owner, Phone, Signed};
use backup::{BackupService, BoxFuture, Options, Pause, Still};
use broker::Backup as _;
use capsule_core::{CapsulePaths, ManualClock};
use id_core::log::{Kind, State};
use id_core::{Digest, Error, KeyAlg, PrincipalId, PublicKey, Signer};
use id_eth::EthKey;
use isonomic_proto::account::{PairingState, PairingStep, WalletPairing};
use isonomic_proto::backup::{BackUpNow, Configure, Destination, Restore, Snapshot};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rusqlite::Connection;
use tokio::sync::{watch, Notify, Semaphore};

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

/// A computer's key in a made-up account.
pub struct Key(Ed25519KeyPair);

impl Key {
    pub fn new(n: u8) -> Self {
        Key(Ed25519KeyPair::from_seed_unchecked(&[n; 32]).unwrap())
    }
}

impl Signer for Key {
    fn public_key(&self) -> PublicKey {
        PublicKey::new(KeyAlg::Ed25519, self.0.public_key().as_ref().to_vec()).unwrap()
    }
    fn sign(&self, framed: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(self.0.sign(framed).as_ref().to_vec())
    }
}

/// How the phone wallet signs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wallet {
    /// The owner wallet, the same way each time.
    Owner,
    /// Another wallet than the owner.
    Other,
    /// A contract wallet: no 65-byte signature.
    Contract,
    /// Its second signature differs from its first.
    Unsteady,
}

/// The owner wallet's key.
pub fn owner_key() -> EthKey {
    EthKey::from_seed(&[7; 32])
}

pub const CHAIN: u64 = 31337;

/// A made-up account: its computers (key seed, entry that added it, when),
/// whether a phone wallet owns it, and how that wallet signs. Shared by
/// the computers in it.
pub struct Book {
    pub computers: Vec<(u8, u64, u64)>,
    pub owned: bool,
    pub wallet: Wallet,
    /// What each approval asked: false refuses it.
    pub confirms: bool,
    pub asked: Vec<String>,
}

pub type Shared = Arc<Mutex<Book>>;

pub fn account(owned: bool) -> Shared {
    Arc::new(Mutex::new(Book {
        computers: Vec::new(),
        owned,
        wallet: Wallet::Owner,
        confirms: true,
        asked: Vec::new(),
    }))
}

/// One computer's view of a made-up account.
pub struct Account {
    pub book: Shared,
    pub seed: u8,
}

pub fn fingerprint(seed: u8) -> String {
    Key::new(seed).public_key().fingerprint().to_hex()
}

impl backup::Account for Account {
    fn member(&self) -> Result<Place, String> {
        let book = self.book.lock().unwrap();
        let this = Key::new(self.seed).public_key();
        let computers: Vec<Member> = book
            .computers
            .iter()
            .zip(1..)
            .map(|(&(seed, added_in, added_at), number)| {
                let key = Key::new(seed).public_key();
                Member {
                    name: match key == this {
                        true => "This computer".to_string(),
                        false => format!("Computer {number}"),
                    },
                    key,
                    added_in,
                    added_at,
                }
            })
            .collect();
        let keys: BTreeMap<_, _> = computers.iter().map(|c| (c.key.clone(), None)).collect();
        Ok(Place {
            state: State {
                id: PrincipalId::new("did:iso:test").unwrap(),
                kind: Kind::Person,
                controller: None,
                keys,
                next: Vec::new(),
                bindings: BTreeMap::new(),
                owners: Default::default(),
                head: Digest::of("test", b"head"),
                seq: 0,
                at: 0,
            },
            this: Arc::new(Key::new(self.seed)),
            computers,
        })
    }

    fn owner(&self) -> Result<Option<Owner>, String> {
        let owned = self.book.lock().unwrap().owned;
        Ok(owned.then(|| Owner {
            wallet: owner_key().address(),
            chain_id: CHAIN,
        }))
    }

    fn sign(&self, message: Vec<u8>, times: u8) -> BoxFuture<'_, Result<Phone, WireError>> {
        let wallet = self.book.lock().unwrap().wallet;
        Box::pin(async move {
            let key = match wallet {
                Wallet::Other => EthKey::from_seed(&[8; 32]),
                _ => owner_key(),
            };
            let signatures = (0..times)
                .map(|n| match wallet {
                    Wallet::Contract => vec![1; 96],
                    Wallet::Unsteady if n == 1 => key.sign_message(&[&message[..], b"!"].concat()),
                    _ => key.sign_message(&message),
                })
                .collect();
            let first = PairingStep {
                step: 1,
                state: PairingState::Waiting,
            };
            let (_tell, steps) = watch::channel((first, 0));
            let signed = Signed {
                wallet: key.address(),
                signatures,
            };
            Ok(Phone {
                pairing: WalletPairing {
                    session: "s1".into(),
                    uri: "wc:made-up".into(),
                    expires_at: NOW + 300,
                    computer_name: "Mac".into(),
                    fingerprint: fingerprint(self.seed),
                },
                steps,
                answer: Box::pin(async move { Ok(signed) }),
            })
        })
    }

    fn confirm(&self, reason: String) -> BoxFuture<'_, Result<(), WireError>> {
        let mut book = self.book.lock().unwrap();
        book.asked.push(reason);
        let answer = match book.confirms {
            true => Ok(()),
            false => Err(WireError::new(ErrorCode::AccountRefused, "You cancelled.")),
        };
        Box::pin(async move { answer })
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
