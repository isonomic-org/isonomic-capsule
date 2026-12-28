// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The check before a signature that moves money or changes the account's
//! keys: the person confirms with Touch ID or the Mac's password
//! ([`crate::presence`]). Anything else is not asked. What signs such an
//! operation takes the [`Confirmed`] this gives, so the question cannot be
//! skipped by mistake.

use std::sync::Arc;

use isonomic_proto::wallet::ChainCall;

use crate::presence::{reason_or_default, Presence, PresenceError};
use crate::WalletError;

/// What an operation does, for whether the person must confirm it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Sends money, or calls an app's contract from the wallet, which
    /// may move money.
    MovesMoney,
    /// Adds, removes or rotates a key of the account, or changes who may.
    ChangesKeys,
    /// Neither: nothing is asked.
    Neither,
}

impl Effect {
    pub fn needs_presence(self) -> bool {
        self != Effect::Neither
    }
}

/// An operation about to be signed: what it does, the reason the person
/// reads ("Isonomic is trying to <reason>.") and the calls it makes on the
/// chain, which are what is signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    pub effect: Effect,
    pub reason: String,
    /// Made together, in order; none for a change to the account's keys.
    pub calls: Vec<ChainCall>,
}

/// Proof that the person confirmed this operation, or that it needed no
/// confirmation. Only [`Gate::confirm`] makes one, and it holds the
/// operation it was given for: what signs takes the operation from here,
/// so a yes to one operation never signs another.
#[derive(Debug)]
pub struct Confirmed {
    operation: Operation,
}

impl Confirmed {
    /// The operation the person confirmed.
    pub fn operation(&self) -> &Operation {
        &self.operation
    }

    pub fn effect(&self) -> Effect {
        self.operation.effect
    }
}

/// Asks the person before what moves money or changes keys.
#[derive(Clone)]
pub struct Gate {
    presence: Arc<dyn Presence>,
}

impl Gate {
    pub fn new(presence: Arc<dyn Presence>) -> Self {
        Self { presence }
    }

    /// Ask the person to confirm `operation` when it moves money or
    /// changes keys. Blocks while they answer: call it off the runtime.
    pub fn confirm(&self, operation: Operation) -> Result<Confirmed, WalletError> {
        if operation.effect.needs_presence() {
            self.presence
                .confirm(reason_or_default(&operation.reason))?;
        }
        Ok(Confirmed { operation })
    }

    /// [`Gate::confirm`], off the async runtime.
    pub async fn confirm_async(&self, operation: Operation) -> Result<Confirmed, WalletError> {
        let gate = self.clone();
        tokio::task::spawn_blocking(move || gate.confirm(operation))
            .await
            .unwrap_or_else(|_| {
                Err(WalletError::NotConfirmed(PresenceError::Unavailable(
                    "the question stopped before it was answered".into(),
                )))
            })
    }
}
