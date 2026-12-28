// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The account's Cloud Vault, through the `cloud-vault` client: the
//! engine's packs and heads as they are at a folder, signed and sent.
//!
//! - The account is opened at the first use with this computer's keys,
//!   made from a seed kept in the key store
//!   (`vault::names::cloud_vault_seed`), with the kit it was opened with.
//!   It is found again from the person's recovery kit, which names its
//!   pointer and opens it ([`Seal`]): Vault's own way in is still that
//!   stand-in, so for now Cloud Vault needs the kit on this computer
//!   ([`Unopened::NeedsKit`]). It opens nothing of the backups: their key
//!   is opened only as a folder's is ([`crate::openers`]).
//! - On a computer that isn't in the account, the kit opens it to read: a
//!   restore works, a save there is refused ([`store`]).
//! - The small files beside the snapshots (each Capsule's list of wraps,
//!   each computer's opening key) are kept in the account's wraps blob,
//!   which Vault keeps for the engine ([`sides`]).

mod sides;
mod store;

use std::sync::{Arc, Mutex, PoisonError};

use cloud_vault::{Account, Endpoint, Opening, Seeds};
use isonomic_proto::backup::{Plan, Vault as Usage};
use zeroize::Zeroizing;

use crate::{CloudVault, Store, Unopened};

/// The person's recovery kit, as far as Vault's stand-in way in needs it.
/// The engine's identity gives it; the seed itself never comes here.
pub trait Seal: Send + Sync + 'static {
    /// The key for the kit the person holds now, and that kit's
    /// fingerprint. None while this computer holds no kit.
    fn current(&self) -> Option<(String, Zeroizing<[u8; 32]>)>;
    /// The key for the kit with fingerprint `kit`, if this computer has it:
    /// its own, or one restored here.
    fn of(&self, kit: &str) -> Option<Zeroizing<[u8; 32]>>;
}

/// What reaching the account's Vault takes.
pub struct Cloud {
    endpoint: Arc<dyn Endpoint>,
    keys: Arc<dyn vault::Vault>,
    seal: Arc<dyn Seal>,
    capsule_id: String,
    /// What the account said last.
    used: Mutex<Option<u64>>,
}

impl Cloud {
    pub fn new(
        endpoint: Arc<dyn Endpoint>,
        keys: Arc<dyn vault::Vault>,
        seal: Arc<dyn Seal>,
        capsule_id: &str,
    ) -> Self {
        Self {
            endpoint,
            keys,
            seal,
            capsule_id: capsule_id.to_owned(),
            used: Mutex::new(None),
        }
    }
}

/// This computer's seed at Vault, in the key store, with the fingerprint
/// of the recovery kit its account was opened with: 32 bytes, then the
/// fingerprint. The account stays under that kit, so it is the one that
/// opens it, though the person makes a new kit since.
struct KeyStoreSeeds<'a> {
    keys: &'a dyn vault::Vault,
    name: String,
    /// The kit a new account is opened with.
    kit: String,
}

/// What is kept under a seed's name.
struct Kept {
    seed: Zeroizing<[u8; 32]>,
    kit: String,
}

/// The seed and the kit's fingerprint kept under `name`.
fn kept(keys: &dyn vault::Vault, name: &str) -> Result<Option<Kept>, Unopened> {
    let damaged =
        || Unopened::Refused("The Cloud Vault key kept on this computer is damaged.".into());
    let Some(kept) = keys.get(name).map_err(Unopened::Unreachable)? else {
        return Ok(None);
    };
    let kept = Zeroizing::new(kept);
    let (seed, kit) = kept.split_at_checked(32).ok_or_else(damaged)?;
    let seed: [u8; 32] = seed.try_into().map_err(|_| damaged())?;
    let kit = String::from_utf8(kit.to_vec()).map_err(|_| damaged())?;
    Ok(Some(Kept {
        seed: Zeroizing::new(seed),
        kit,
    }))
}

impl Seeds for KeyStoreSeeds<'_> {
    fn get(&self) -> Result<Option<Zeroizing<[u8; 32]>>, String> {
        match kept(self.keys, &self.name) {
            Ok(found) => Ok(found.map(|kept| kept.seed)),
            Err(_) => Err("the Cloud Vault key kept here can't be read".into()),
        }
    }

    fn make(&self) -> Result<Zeroizing<[u8; 32]>, String> {
        let seed = cloud_vault::keys::random()?;
        let kept = Zeroizing::new([&seed[..], self.kit.as_bytes()].concat());
        self.keys.put_once(&self.name, &kept)?;
        Ok(seed)
    }
}

impl CloudVault for Cloud {
    fn open(&self) -> Result<Arc<dyn Store>, Unopened> {
        let name = vault::names::cloud_vault_seed(&self.capsule_id);
        let (kit, secret) = match kept(&*self.keys, &name)? {
            Some(Kept { kit, .. }) => {
                let secret = self.seal.of(&kit).ok_or(Unopened::NeedsKit)?;
                (kit, secret)
            }
            None => self.seal.current().ok_or(Unopened::NeedsKit)?,
        };
        let seeds = KeyStoreSeeds {
            keys: &*self.keys,
            name,
            kit,
        };
        let account = Account::connect(
            Arc::clone(&self.endpoint),
            Opening::from_secret(&secret),
            &seeds,
        )
        .map_err(store::unopened)?;
        let used = account.usage().map(|u| u.stored_bytes);
        *self.used.lock().unwrap_or_else(PoisonError::into_inner) = used;
        Ok(Arc::new(store::VaultStore::new(account)))
    }

    fn usage(&self) -> Option<Usage> {
        let used = (*self.used.lock().unwrap_or_else(PoisonError::into_inner))?;
        // Vault is free while it is tested.
        Some(Usage {
            plan: Plan::Testing,
            used,
        })
    }
}
