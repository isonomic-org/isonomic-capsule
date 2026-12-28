// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The account as backups see it (`backup::Account`): this computer's place
//! in it, the owner phone wallet, a phone signing through the account's
//! WalletConnect pairing, and the Mac's password or Touch ID.

use std::sync::Arc;

use account::{computer_name, Accounts, Wire};
use backup::openers::{Computer, Member, Owner, Phone, Signed};
use backup::BoxFuture;
use id_core::Signer;
use isonomic_proto::{ErrorCode, WireError};
use wallet::PresenceError;

pub(crate) struct BackupAccount {
    pub accounts: Arc<Accounts>,
    pub wire: Arc<Wire>,
    pub presence: Arc<dyn wallet::Presence>,
}

impl backup::Account for BackupAccount {
    fn member(&self) -> Result<Member, String> {
        let member = self.accounts.member().map_err(|e| e.to_string())?;
        let this = member.this.public_key();
        let computers = member
            .computers
            .into_iter()
            .zip(1..)
            .map(|(device, number)| Computer {
                name: computer_name(device.key == this, number),
                key: device.key,
                added_in: device.added_in,
                added_at: device.added_at,
            })
            .collect();
        Ok(Member {
            state: member.state,
            this: Arc::new(member.this),
            computers,
        })
    }

    fn owner(&self) -> Result<Option<Owner>, String> {
        let owner = self.accounts.owner().map_err(|e| e.to_string())?;
        Ok(owner.map(|owner| Owner {
            wallet: owner.wallet,
            chain_id: owner.chain_id,
        }))
    }

    fn sign(&self, message: Vec<u8>, times: u8) -> BoxFuture<'_, Result<Phone, WireError>> {
        Box::pin(async move {
            let signing = self.wire.phone_sign(message, times).await?;
            let answer = signing.answer;
            Ok(Phone {
                pairing: signing.pairing,
                steps: signing.steps,
                answer: Box::pin(async move {
                    answer.await.map(|signed| Signed {
                        wallet: signed.wallet,
                        signatures: signed.signatures,
                    })
                }),
            })
        })
    }

    fn confirm(&self, reason: String) -> BoxFuture<'_, Result<(), WireError>> {
        let presence = Arc::clone(&self.presence);
        Box::pin(async move {
            let asked = tokio::task::spawn_blocking(move || presence.confirm(&reason)).await;
            let why = match asked {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(PresenceError::Refused)) => {
                    "Touch ID or your password didn't confirm it's you, so nothing changed."
                        .to_string()
                }
                Ok(Err(PresenceError::Cancelled)) => "You cancelled, so nothing changed.".into(),
                Ok(Err(PresenceError::Unavailable(why))) => format!(
                    "This computer can't ask for Touch ID or your password ({why}), so nothing \
                     changed."
                ),
                Err(e) => return Err(WireError::new(ErrorCode::Internal, e.to_string())),
            };
            Err(WireError::new(ErrorCode::AccountRefused, why))
        })
    }
}
