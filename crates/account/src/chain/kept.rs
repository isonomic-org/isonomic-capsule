// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What this computer keeps about a wallet's account on a chain, in the
//! Capsule as `account/wallet.json`. It holds no secret. A sign-out leaves it:
//! the account's first record can only be made again from it, and the chain
//! goes on naming this computer.

use std::path::{Path, PathBuf};

use id_core::PublicKey;
use id_eth::wallet::WalletAccount;
use id_eth::{Address, EthKey};
use identity::AccountKeys;
use serde::{Deserialize, Serialize};
use wallet_login_test::NewComputer;

const VERSION: u32 = 1;

/// A computer of the account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    device: PublicKey,
    /// When this computer first read of it, in Unix seconds: the chain's
    /// record does not say when it joined.
    seen: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kept {
    version: u32,
    pub device: PublicKey,
    encryption: PublicKey,
    rotation: PublicKey,
    /// Random, made with the keys: a part of the account's first record.
    nonce: [u8; 16],
    /// The wallet whose signature the chain has, or may have.
    pub wallet: Option<Address>,
    /// The account's computers, as last read from the chain.
    computers: Vec<Seen>,
}

fn file(root: &Path) -> PathBuf {
    root.join("account").join("wallet.json")
}

/// What is kept in the Capsule at `root`, if anything.
pub(super) fn read(root: &Path) -> Result<Option<Kept>, String> {
    let bad = |why: String| {
        format!("Isonomic can't read what it kept about your wallet's account ({why}).")
    };
    let text = match std::fs::read(file(root)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(bad(e.to_string())),
    };
    let kept: Kept = serde_json::from_slice(&text).map_err(|e| bad(e.to_string()))?;
    match kept.version {
        VERSION => Ok(Some(kept)),
        other => Err(bad(format!("version {other} is not known"))),
    }
}

pub(super) fn write(root: &Path, kept: &Kept) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(kept).map_err(|e| e.to_string())?;
    capsule_core::durable::write(&file(root), &text).map_err(|e| {
        format!("Isonomic couldn't save your account in its data folder ({e}). Try again.")
    })
}

/// What is kept for `keys`, begun now if nothing is. If the key store lost
/// the keys, this is a new computer to the account: what was kept for the
/// old ones is moved aside, never deleted.
pub(super) fn begin(root: &Path, keys: AccountKeys) -> Result<Kept, String> {
    let old = read(root)?;
    let same = |k: &Kept| {
        k.device == keys.device && k.encryption == keys.encryption && k.rotation == keys.rotation
    };
    let wallet = match old {
        Some(old) if same(&old) => return Ok(old),
        Some(old) => {
            let folder = root.join("account");
            let mut names = (1u32..).map(|n| folder.join(format!("wallet-replaced-{n}.json")));
            let free = names.find(|name| !name.exists()).ok_or("no name is left")?;
            std::fs::rename(file(root), free)
                .map_err(|e| format!("Isonomic couldn't write in its data folder ({e})."))?;
            old.wallet
        }
        None => None,
    };
    let random = EthKey::generate().address();
    let kept = Kept {
        version: VERSION,
        device: keys.device,
        encryption: keys.encryption,
        rotation: keys.rotation,
        nonce: std::array::from_fn(|i| random[i]),
        wallet,
        computers: Vec::new(),
    };
    write(root, &kept)?;
    Ok(kept)
}

impl Kept {
    /// As the identity library asks for it. `name` is what the page shows.
    pub fn computer(&self, name: String) -> NewComputer {
        NewComputer {
            name,
            device_key: self.device.clone(),
            // A scheme byte, then the key.
            encryption_key: [&[2], &self.encryption.bytes[..]].concat(),
            rotation_key: self.rotation.clone(),
            nonce: self.nonce,
        }
    }

    /// Take over the account's computers as the chain has them.
    pub fn update(&mut self, account: &WalletAccount, now: u64) {
        let old = std::mem::take(&mut self.computers);
        let computers = account.computers().iter().map(|computer| {
            let known = old.iter().find(|c| c.device == computer.device_key);
            Seen {
                device: computer.device_key.clone(),
                seen: known.map_or(now, |c| c.seen),
            }
        });
        self.computers = computers.collect();
    }

    /// Whether this computer was in the account when it was last read.
    pub fn is_in(&self) -> bool {
        self.computers.iter().any(|c| c.device == self.device)
    }

    /// Each computer's fingerprint, when it was first read of, and whether
    /// it is this one.
    pub fn shown(&self) -> Vec<(String, u64, bool)> {
        let computers = self.computers.iter();
        computers
            .map(|c| {
                (
                    c.device.fingerprint().to_hex(),
                    c.seen,
                    c.device == self.device,
                )
            })
            .collect()
    }
}
