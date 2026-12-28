// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The owner phone wallet's root: the fixed message it signs for key
//! number 1 of the account, and the checks on what it signed
//! (`id_backup::wallet`). The account is the owner wallet's address, as the
//! wallet's word to let a computer in names it.

use id_backup::wallet::{self, KeyOf, WalletError};
use id_backup::Root;
use isonomic_proto::{ErrorCode, WireError};

use super::Owner;

/// The root's key number: 1 until the owner wallet can be replaced or the
/// key turned.
pub(crate) const NUMBER: u64 = 1;

/// What the wallet signs for `owner`'s backups.
pub(crate) fn key_of(owner: &Owner) -> KeyOf {
    KeyOf {
        account: owner.wallet,
        chain_id: owner.chain_id,
        number: NUMBER,
    }
}

pub(crate) fn unsupported() -> WireError {
    WireError::new(
        ErrorCode::BackupWalletUnsupported,
        "This wallet can't open your backups. Add a second computer instead.",
    )
}

pub(crate) fn mismatch() -> WireError {
    WireError::new(
        ErrorCode::BackupWalletMismatch,
        "Another wallet signed. Sign with the wallet that owns your account.",
    )
}

fn refused(error: WalletError) -> WireError {
    match error {
        WalletError::NotOwner => mismatch(),
        WalletError::Unsupported | WalletError::Malformed => unsupported(),
    }
}

/// The root two signatures of the same message bring, when a wallet is
/// linked: the first must be the owner's, and the second the same.
pub(crate) fn linked(owner: &Owner, signatures: &[Vec<u8>]) -> Result<Root, WireError> {
    let [first, second] = signatures else {
        return Err(unsupported());
    };
    let root = wallet::root(&key_of(owner), &owner.wallet, first).map_err(refused)?;
    match wallet::same_signature(first, second) {
        true => Ok(root),
        false => Err(unsupported()),
    }
}

/// The root one signature brings, to open a backup with.
pub(crate) fn opened(owner: &Owner, signatures: &[Vec<u8>]) -> Result<Root, WireError> {
    let [signature] = signatures else {
        return Err(unsupported());
    };
    wallet::root(&key_of(owner), &owner.wallet, signature).map_err(refused)
}

/// The wallet's address, as the window shows it.
pub(crate) fn shown(owner: &Owner) -> String {
    id_eth::call::checksummed(&owner.wallet)
}
