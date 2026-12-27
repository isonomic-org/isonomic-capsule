// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Telling the window of a computer that joined the account elsewhere.
//!
//! An email account is read from the sign-in service ([`crate::Emails`]), a wallet
//! account from whoever keeps the logs of wallet accounts
//! ([`identity::WalletLogs`]). Either way the longer key log is kept here,
//! so `account.devices` grows, and each join is told once
//! (`identity::Person::email_catch_up`). An account on a chain reads its
//! computers from the chain when asked, and tells of none yet; nothing
//! else keeps the built-in wallet with the kit alone, so none join it.

use iam_email_login::NewComputer;
use isonomic_proto::account::{AccountChange, ChangeKind, Device, DeviceKind};

use super::Inner;
use crate::keeper::Keeper;
use crate::Accounts;

impl Inner {
    /// [`super::Wire::catch_up`], blocking.
    pub(super) fn catch_up(&self) -> usize {
        if !(self.network)() {
            return 0;
        }
        let keeper = match self.accounts.account() {
            Ok(Some(account)) => account.keeper(),
            _ => return 0,
        };
        let mut tell = |joined: &NewComputer| self.tell_joined(joined);
        let looked = match (keeper, &self.emails) {
            (Keeper::Service, Some(emails)) => emails.catch_up(&mut tell).map_err(|e| e.message),
            (Keeper::Service, None) | (Keeper::ThisComputer, _) => Ok(0),
            (Keeper::Wallet, _) => wallet_catch_up(&self.accounts, &mut tell),
        };
        looked.unwrap_or_else(|why| {
            capsule_core::log::line(&format!(
                "account: could not look for computers that joined ({why})"
            ));
            0
        })
    }

    /// Tell the window that `joined` came into the account. False, so it
    /// is kept for the next look, when nobody is listening.
    fn tell_joined(&self, joined: &NewComputer) -> bool {
        if self.changes.receiver_count() == 0 {
            return false;
        }
        let Ok(account) = self.shown() else {
            return false;
        };
        let fingerprint = joined.join.computer.fingerprint().to_hex();
        let device = self
            .computers()
            .ok()
            .and_then(|all| all.into_iter().find(|d| d.fingerprint == fingerprint))
            .unwrap_or_else(|| Device {
                id: fingerprint.clone(),
                name: "A new computer".to_string(),
                kind: DeviceKind::Other,
                added: joined.join.at,
                fingerprint,
                key_store: None,
                this: false,
                pending: false,
            });
        self.changes
            .send(AccountChange {
                what: ChangeKind::DeviceJoined,
                device: Some(device),
                account,
            })
            .is_ok()
    }
}

/// Read a wallet account from the keeper of wallet logs. Takes the
/// sign-in's turn, so it never runs beside one finishing. Nothing without
/// a keeper, or for an account on a chain.
fn wallet_catch_up(
    accounts: &Accounts,
    tell: &mut dyn FnMut(&NewComputer) -> bool,
) -> Result<usize, String> {
    let Some(logs) = &accounts.logs else {
        return Ok(0);
    };
    // Its computers are read from the chain, under the same turn as here.
    let record = crate::record::read(&accounts.root).ok().flatten();
    if record.is_some_and(|record| record.on_chain) {
        return Ok(0);
    }
    let _turn = accounts.chain.turn();
    let looked = accounts.identity.wallet_catch_up(logs.as_ref(), tell);
    looked.map_err(|e| e.to_string())
}
