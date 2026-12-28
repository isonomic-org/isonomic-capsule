// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who can open a Capsule's backup, and how a computer that cannot comes
//! to.
//!
//! Each backup key is sealed to every party that may open it, in a signed
//! list kept beside the snapshots (`wraps/<capsule>`, the identity
//! library's `id_backup::wraps`): a computer of the account, or the owner
//! phone wallet's root, from one fixed signature. Nothing else opens it,
//! and no service holds more than sealed bytes.
//!
//! - [`card`]: the key this computer's wraps are sealed to, published
//!   beside the snapshots and signed by its key in the account's key log.
//! - [`list`]: reading and writing the list at a destination: at each save
//!   to every established computer, every computer approved, and the
//!   recorded root.
//! - [`wallet`]: the owner wallet's root, from its signature.
//! - [`kept`]: what this computer keeps of it (the root it recorded, the
//!   computers it approved, who could open it last).
//!
//! The account itself is the engine's ([`Account`]); [`stand_in`] makes one
//! up for tests.

pub(crate) mod card;
pub(crate) mod kept;
pub(crate) mod list;
#[cfg(feature = "stand-in")]
pub mod stand_in;
pub(crate) mod wallet;

use std::sync::Arc;

use id_core::log::State;
use id_core::{PublicKey, Signer};
use isonomic_proto::account::{PairingStep, WalletPairing};
use isonomic_proto::WireError;
use tokio::sync::watch;

use crate::BoxFuture;

/// The account this computer is in, as backups need it. The engine gives
/// it. Calls without a future may block on the key store.
pub trait Account: Send + Sync + 'static {
    /// This computer's place in its account, or in its own ID before it
    /// signs in to one.
    fn member(&self) -> Result<Member, String>;
    /// The owner phone wallet, if the person signed in with one.
    fn owner(&self) -> Result<Option<Owner>, String>;
    /// Pair the phone wallet and ask it to sign `message`, `times` times
    /// (1 or 2).
    fn sign(&self, message: Vec<u8>, times: u8) -> BoxFuture<'_, Result<Phone, WireError>>;
    /// Ask the person at this computer to confirm, with the Mac's password
    /// or Touch ID, `reason` being what they read.
    fn confirm(&self, reason: String) -> BoxFuture<'_, Result<(), WireError>>;
}

/// A computer's place in its account.
pub struct Member {
    /// The key log as it stands.
    pub state: State,
    /// Its entries, as the account's Cloud Vault is given them.
    pub log: Vec<id_core::Signed>,
    /// This computer's key in it.
    pub this: Arc<dyn Signer + Send + Sync>,
    /// The computers in it, oldest first.
    pub computers: Vec<Computer>,
}

/// One computer of the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    pub key: PublicKey,
    /// The name to show, as `account.devices` gives it.
    pub name: String,
    /// The number of the key log entry that added it: 0 for the computer
    /// that made the account.
    pub added_in: u64,
}

/// The owner phone wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub wallet: [u8; 20],
    /// The chain its word names.
    pub chain_id: u64,
}

/// A phone wallet asked to sign: the pairing to show, where it stands with
/// how many signatures it was asked for, and the answer.
pub struct Phone {
    pub pairing: WalletPairing,
    pub steps: watch::Receiver<(PairingStep, u8)>,
    pub answer: BoxFuture<'static, Result<Signed, WireError>>,
}

/// What the wallet signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub wallet: [u8; 20],
    pub signatures: Vec<Vec<u8>>,
}

impl Member {
    /// The key of this computer.
    pub fn this_key(&self) -> PublicKey {
        self.this.public_key()
    }

    /// The computer with `key`, if it is in the account.
    pub fn computer(&self, key: &PublicKey) -> Option<&Computer> {
        self.computers.iter().find(|c| c.key == *key)
    }

    /// The computer whose key has the fingerprint `id`, as
    /// `account.devices` gives it.
    pub fn by_id(&self, id: &str) -> Option<&Computer> {
        self.computers
            .iter()
            .find(|c| c.key.fingerprint().to_hex() == id)
    }

    /// Whether the computer with `key` is established: for now, only the
    /// one that made the account. Every other is on probation, as the key
    /// log's time of a join is the joining entry's own; its end waits on a
    /// join time the account's contract keeps. Until then it records no
    /// root, approves no computer, and is sealed to only once approved.
    pub fn established(&self, key: &PublicKey) -> bool {
        self.computer(key).is_some_and(|c| c.added_in == 0)
    }
}
