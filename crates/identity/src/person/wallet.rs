// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Linking a wallet to the person's ID: one entry in the key log that binds
//! the wallet's address as the ID's owner, proved from both sides. The
//! wallet signed the ID (the identity library's owner message, which lets
//! the wallet bring in a new computer later), and this computer's
//! rotation key signs the entry. Anyone can check both offline.
//!
//! This links a wallet to the ID made **on this computer**. A wallet that
//! has an account already lets this computer into it: `wallet_account`.
//!
//! A rotation key signs once. The entry commits a fresh one, labelled
//! `device-rotation-<n>` for the entry `n` that commits it (the first, made
//! with the ID, is `device-rotation`), and leaves every other commitment,
//! the recovery kit's included, as it was. The fresh key is kept before the
//! log commits to it, and one kept by an attempt stopped part-way is used
//! again; the spent key is deleted once the log is written.

use id_core::log::{Binding, BindingCheck, Commitment, Log, Op, Role};
use id_core::{KeyAlg, PrincipalId, Signer};
use id_eth::Address;
use id_keys::{KeyError, KeyHandle, StoredKey};

use super::{key, Backend, IdentityError, Person};

/// Why a wallet was not linked. Nothing was changed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LinkError {
    #[error("The wallet's signature is not for this computer's Isonomic ID. Nothing was changed.")]
    Proof,
    /// Replacing it would move the ID to another account unasked.
    #[error(
        "This computer's Isonomic ID is already linked to another wallet ({0}). Sign in with \
         that one. Nothing was changed."
    )]
    OtherWallet(String),
    /// An email account takes no owner wallet.
    #[error(
        "This computer's Isonomic ID belongs to an account you sign in to with your email. Sign \
         in with that email. Nothing was changed."
    )]
    Email,
    /// The log's next entry needs a key this computer does not have.
    #[error(
        "Your computer's key store doesn't have the key that changes your Isonomic ID, so the \
         wallet can't be linked. Nothing was changed."
    )]
    NoRotationKey,
    #[error(
        "The wallet couldn't be added to your Isonomic ID's record ({0}). Nothing was changed."
    )]
    Refused(String),
    /// The caller stopped it before anything was kept.
    #[error("{0}")]
    Stopped(String),
    /// The account the wallet has already can't be joined.
    #[error(transparent)]
    Account(#[from] super::EmailError),
    #[error(transparent)]
    Logs(#[from] super::WalletLogsError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
}

impl LinkError {
    pub(super) fn other(bound: &Address) -> Self {
        Self::OtherWallet(format!("0x{}", crate::files::hex(bound)))
    }
}

impl Person {
    /// The account's ID and the wallet its log binds, if it has them: the
    /// own ID's, or those of the account joined beside it.
    pub fn wallet(&self) -> Result<Option<(PrincipalId, Address)>, IdentityError> {
        let side = self.account_side()?;
        Ok(self.read_side(side)?.and_then(|log| {
            let address = id_eth::bound_address(log.state())?;
            Some((log.id().clone(), address))
        }))
    }

    /// Bind the wallet at `address` to the person's ID, making the ID first
    /// if there is none. `proof` is the wallet's signature over the ID's owner
    /// message. The owner already, it is left as it is; with another one bound, it is refused.
    /// Gives the ID.
    ///
    /// `go` is given the log to be kept, once the key store has answered and
    /// before anything is written; its refusal changes nothing.
    pub fn link_wallet(
        &self,
        address: &Address,
        proof: &[u8],
        go: &dyn Fn(&Log) -> Result<(), LinkError>,
    ) -> Result<PrincipalId, LinkError> {
        self.get()?;
        // No restore changes the log between its read here and its write.
        let _kit = self.kit_lock();
        self.finish_stopped()?;
        let mut log = self
            .read()?
            .ok_or_else(|| IdentityError::Unreadable("it is gone".into()))?;
        let binding = Binding {
            scheme: id_eth::SCHEME.to_string(),
            subject: address.to_vec(),
            proof: proof.to_vec(),
        };
        if !id_eth::EthBinding.owns(log.id(), &binding) {
            return Err(LinkError::Proof);
        }
        if self.email_claimed(&log)? {
            return Err(LinkError::Email);
        }
        match id_eth::bound_address(log.state()) {
            Some(bound) if bound == *address => {
                // A recovery kit's entry ends the wallet's say until it is
                // bound again.
                if id_eth::owner_address(log.state()).is_some() {
                    go(&log)?;
                    return Ok(log.id().clone());
                }
            }
            Some(bound) => return Err(LinkError::other(&bound)),
            None => {}
        }
        let backend = self.backend()?;
        let rotation = self.rotation_key(&backend, &log)?;
        let spent = rotation.public_key().fingerprint();
        let fresh = key(
            &backend.keys,
            &self.label(&format!("device-rotation-{}", log.state().seq + 1)),
            KeyAlg::P256,
        )?;
        let mut next: Vec<Commitment> = log.state().next.clone();
        next.retain(|c| c.key != spent);
        next.push(Commitment::device(&fresh.public_key()));
        let at = self.now().max(log.state().at);
        log.append(
            vec![Op::Bind(binding)],
            next,
            at,
            &rotation,
            &crate::directory::checks(),
        )
        .map_err(|e| LinkError::Refused(format!("{e:?}")))?;
        go(&log)?;
        self.write(&log)?;
        let _ = self.logs.accept(log.entries());
        if let Err(e) = rotation.destroy() {
            // Spent: the log never takes it again. Only untidy.
            capsule_core::log::line(&format!(
                "identity: a spent rotation key was left in the key store ({e})"
            ));
        }
        Ok(log.id().clone())
    }

    /// This computer's key that may sign the log's next entry. Another
    /// computer may have written the latest entries, so it is looked for
    /// from the newest entry back.
    pub(super) fn rotation_key(
        &self,
        backend: &Backend,
        log: &Log,
    ) -> Result<StoredKey, LinkError> {
        let state = log.state();
        let numbered = (1..=state.seq)
            .rev()
            .map(|n| format!("device-rotation-{n}"));
        let first = [super::email::JOINED_ROTATION, "device-rotation"].map(String::from);
        for what in numbered.chain(first) {
            let handle = KeyHandle(self.label(&what));
            let key = match StoredKey::open(backend.keys.clone(), handle) {
                Ok(key) => key,
                Err(KeyError::NotFound) => continue,
                Err(e) => return Err(IdentityError::KeyStore(e.to_string()).into()),
            };
            let fingerprint = key.public_key().fingerprint();
            let committed = |c: &Commitment| c.role == Role::Device && c.key == fingerprint;
            if state.next.iter().any(committed) {
                return Ok(key);
            }
        }
        Err(LinkError::NoRotationKey)
    }
}
