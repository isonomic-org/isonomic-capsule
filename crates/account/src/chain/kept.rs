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
    /// Which set of this computer's keys: a lost one is not used again.
    set: u32,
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
    write_as(&file(root), kept)
}

fn write_as(file: &Path, kept: &Kept) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(kept).map_err(|e| e.to_string())?;
    capsule_core::durable::write(file, &text).map_err(|e| {
        format!("Isonomic couldn't save your account in its data folder ({e}). Try again.")
    })
}

/// What is kept, begun now if nothing is. `keys` gives a set of keys by its
/// number. If the key store lost any of them, this is a new computer to the
/// account, with a set of its own: what was kept for the old one is copied
/// aside first.
pub(super) fn begin(
    root: &Path,
    keys: impl Fn(u32) -> Result<AccountKeys, String>,
) -> Result<Kept, String> {
    let old = read(root)?;
    let (set, wallet) = match old {
        Some(old) => {
            let now = keys(old.set)?;
            let kept = (&old.device, &old.encryption, &old.rotation);
            if kept == (&now.device, &now.encryption, &now.rotation) {
                return Ok(old);
            }
            let aside = format!("wallet-replaced-{}.json", old.set);
            write_as(&root.join("account").join(aside), &old)?;
            (old.set + 1, old.wallet)
        }
        None => (1, None),
    };
    let keys = keys(set)?;
    let random = EthKey::generate().address();
    let kept = Kept {
        version: VERSION,
        set,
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
