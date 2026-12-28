// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The account's Cloud Vault, through the `cloud-vault` client: the
//! engine's packs and heads as they are at a folder, signed and sent.
//!
//! - The account's record is reached with this computer's key in the
//!   account's key log, and found by the finder kept in the key store
//!   (`vault::names::cloud_vault_finder`). A computer that keeps none opens
//!   the record with the public parts of the owner wallet's root, kept since
//!   `backup.wallet_link` or since the wallet last signed here; while the
//!   wallet signs, its root also finds the record when no computer is left
//!   ([`Unopened::NeedsWallet`] until it does).
//! - A computer the owner wallet let into the account after the others were
//!   lost is let in at Vault by its key log, and saves there.
//! - Beside the snapshots Vault keeps one file: the list of wraps of the
//!   Capsule that saves there, which it checks against the key log
//!   ([`store`]). It opens nothing of the backups: their key is opened only
//!   as a folder's is ([`crate::openers`]).

mod store;

use std::sync::{Arc, Mutex, PoisonError};

use cloud_vault::keys::Finder;
use cloud_vault::log::Tip;
use cloud_vault::{Account, Endpoint, Finders, Me, Way};
use isonomic_proto::backup::{Plan, Vault as Usage};

use crate::{CloudVault, Reach, Store, Unopened};

/// What reaching the account's Vault takes.
pub struct Cloud {
    endpoint: Arc<dyn Endpoint>,
    keys: Arc<dyn vault::Vault>,
    capsule_id: String,
    /// What the account said last.
    used: Mutex<Option<u64>>,
}

impl Cloud {
    pub fn new(endpoint: Arc<dyn Endpoint>, keys: Arc<dyn vault::Vault>, capsule_id: &str) -> Self {
        Self {
            endpoint,
            keys,
            capsule_id: capsule_id.to_owned(),
            used: Mutex::new(None),
        }
    }
}

/// The finder in the key store, under the Capsule's name for it.
struct KeyStoreFinders<'a> {
    keys: &'a dyn vault::Vault,
    name: String,
}

impl Finders for KeyStoreFinders<'_> {
    fn get(&self) -> Result<Option<Finder>, String> {
        let Some(kept) = self.keys.get(&self.name)? else {
            return Ok(None);
        };
        let kept = zeroize::Zeroizing::new(kept);
        let bytes: [u8; 32] = kept
            .as_slice()
            .try_into()
            .map_err(|_| "the Cloud Vault finder kept on this computer is damaged")?;
        Ok(Some(Finder::new(bytes)))
    }

    fn keep(&self, finder: &Finder) -> Result<(), String> {
        self.keys.set(&self.name, finder.expose())
    }
}

impl CloudVault for Cloud {
    fn open(&self, reach: &Reach<'_>) -> Result<Arc<dyn Store>, Unopened> {
        let way = match (reach.root, reach.opening) {
            (Some(root), _) => Way::Root(root),
            (None, Some(opening)) => Way::Opening(opening.clone()),
            (None, None) => return Err(Unopened::NeedsWallet),
        };
        let member = reach.member;
        let me = Me {
            key: Arc::clone(&member.this),
            log: member.log.clone(),
            person: member.state.id.clone(),
            tip: Tip::of(&member.state),
        };
        let finders = KeyStoreFinders {
            keys: &*self.keys,
            name: vault::names::cloud_vault_finder(&self.capsule_id),
        };
        let account = Account::connect(Arc::clone(&self.endpoint), me, way, &finders)
            .map_err(store::unopened)?;
        if let Some(why) = account.refused() {
            capsule_core::log::line(&format!(
                "backup: Cloud Vault didn't take this computer's key log ({why}); it reads there \
                 with the wallet and saves nothing"
            ));
        }
        let used = account.usage().stored_bytes;
        *self.used.lock().unwrap_or_else(PoisonError::into_inner) = Some(used);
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
