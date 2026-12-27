// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Learning that another computer signed in to the person's account.
//!
//! [`Person::email_catch_up`] reads an email account from the sign-in
//! service, and [`Person::wallet_catch_up`] a wallet account from whoever
//! keeps the logs of wallet accounts. Each keeps the account's longer key
//! log here (so the computers list grows), and gives the computers that
//! joined since this one last looked, oldest first. The identity library
//! decides what is news (`iam_email_login::notices`).
//!
//! An account joined beside this computer's own ID is read the same way,
//! with the key it joined by, and its records are kept in `identity/joined/`
//! (`beside`).
//!
//! What has been told is kept in `identity/joins-shown.json`, so a notice
//! is given once, across restarts. Only the joins the caller says it told
//! are kept: one nobody heard (no window was open) comes again next time.
//! The first look counts everything in the log kept here as told already,
//! since those computers are not news to this one.

use iam_account::notice::{JoinId, Shown};
use iam_account::Reach;
use iam_email_login::{notices, AdmissionRecord, Client, NewComputer, Service};
use id_core::log::Log;
use id_core::{Digest, PublicKey};
use serde::{Deserialize, Serialize};

use super::beside::Side;
use super::{EmailError, IdentityError, LinkError, Person, WalletLogs};

/// The version of `joins-shown.json` this build writes and reads.
const VERSION: u32 = 1;

/// `identity/joins-shown.json`.
#[derive(Serialize, Deserialize)]
struct Kept {
    version: u32,
    /// The account the joins are of.
    id: String,
    /// Each join told: its entry's digest and the key it added, in hex.
    shown: Vec<(String, String)>,
}

impl Person {
    fn shown_file(&self, side: Side) -> std::path::PathBuf {
        self.side_dir(side).join("joins-shown.json")
    }

    /// The joins told already for account `id`, or `None` if never looked.
    fn read_shown(&self, side: Side, id: &str) -> Result<Option<Shown>, IdentityError> {
        let text = match std::fs::read_to_string(self.shown_file(side)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(IdentityError::Unreadable(e.to_string())),
        };
        // A damaged file, or one of another account, starts over as never
        // looked: nothing in the log here is told again.
        let Some(kept) = serde_json::from_str::<Kept>(&text)
            .ok()
            .filter(|k| k.version == VERSION && k.id == id)
        else {
            return Ok(None);
        };
        let digest = |hex: &str| from_hex(hex).map(Digest::from_bytes);
        Ok(Some(
            kept.shown
                .iter()
                .filter_map(|(entry, key)| {
                    Some(JoinId {
                        entry: digest(entry)?,
                        key: digest(key)?,
                    })
                })
                .collect(),
        ))
    }

    fn keep_shown(&self, side: Side, id: &str, shown: &Shown) -> Result<(), IdentityError> {
        let kept = Kept {
            version: VERSION,
            id: id.to_string(),
            shown: shown
                .ids()
                .map(|j| (j.entry.to_hex(), j.key.to_hex()))
                .collect(),
        };
        let text = serde_json::to_string_pretty(&kept).expect("plain fields serialize");
        crate::files::write_whole(&self.shown_file(side), text.as_bytes())
            .map_err(|e| IdentityError::Save(e.to_string()))
    }

    /// What was told already of the account of `have`, the log kept here.
    /// The first look counts every join in it as told.
    fn shown_or_caught_up(&self, side: Side, have: &Log) -> Result<Shown, IdentityError> {
        let id = have.id().as_str();
        if let Some(shown) = self.read_shown(side, id)? {
            return Ok(shown);
        }
        let shown = Shown::caught_up(have);
        self.keep_shown(side, id, &shown)?;
        Ok(shown)
    }

    /// Give each join in `log` not told yet to `tell`, oldest first, and
    /// keep those it says it told; `own` is this computer's device key.
    /// `admissions` are the service's word on which joins an email code let
    /// in. Gives how many were told.
    fn tell_joins(
        &self,
        side: Side,
        (mut shown, own): (Shown, &PublicKey),
        log: &Log,
        admissions: &[AdmissionRecord],
        tell: &mut dyn FnMut(&NewComputer) -> bool,
    ) -> Result<usize, IdentityError> {
        // `notices` marks every join it gives; only those told are kept.
        let mut looked = shown.clone();
        let news = notices(&mut looked, log, admissions, own);
        let mut told = 0;
        for computer in &news {
            if tell(computer) {
                shown.show(&computer.join, own);
                told += 1;
            }
        }
        if told > 0 {
            self.keep_shown(side, log.id().as_str(), &shown)?;
        }
        Ok(told)
    }

    /// Keep `log`, read from elsewhere, which goes on from the one here.
    /// One joined beside the own ID is kept only while the two still share
    /// no key.
    fn keep_longer(&self, side: Side, log: &Log) -> Result<(), EmailError> {
        if side != Side::Own {
            return self.keep_beside_longer(side, log);
        }
        self.write(log)?;
        let _ = self.logs.accept(log.entries());
        Ok(())
    }

    /// Read the email account from `service` and give each computer that
    /// joined it since the last look to `tell`, oldest first; `tell` says
    /// whether it was told. Nothing for an ID that is no email account.
    /// Gives how many were told.
    pub(crate) fn email_catch_up(
        &self,
        service: &mut dyn Service,
        tell: &mut dyn FnMut(&NewComputer) -> bool,
    ) -> Result<usize, EmailError> {
        let Some(id) = self.email_login()? else {
            return Ok(0);
        };
        self.get()?;
        let _kit = self.kit_lock();
        let (side, have) = self.account_log()?;
        let device = self.side_device(side)?;
        if have.id() != &id {
            return Ok(0);
        }
        let shown = self.shown_or_caught_up(side, &have)?;
        let client = Client::new(&device, Reach::default());
        let held = client.fetch(service, &have, self.now())?;
        if held.log.entries().len() > have.entries().len() {
            // Committing the same managed key: still an email account.
            let email = self.kept_managed_of(side)?.and_then(|k| k.address());
            self.keep_longer(side, &held.log)?;
            self.keep_managed_of(side, &held.log, &held.managed, email.as_ref())?;
        }
        let own = device_public(&device);
        Ok(self.tell_joins(side, (shown, &own), &held.log, &held.admissions, tell)?)
    }

    /// Read the wallet account from `logs` and give each computer that
    /// joined it since the last look to `tell`, as
    /// [`Person::email_catch_up`] does. Nothing for an ID no wallet owns.
    /// A log there that does not go on from the one here, has not this
    /// computer in it, or is no longer the wallet's, is not kept: what is
    /// here is told from.
    pub(crate) fn wallet_catch_up(
        &self,
        logs: &dyn WalletLogs,
        tell: &mut dyn FnMut(&NewComputer) -> bool,
    ) -> Result<usize, LinkError> {
        let Some((_, wallet)) = self.wallet()? else {
            return Ok(0);
        };
        self.get()?;
        let held = logs.log(&wallet)?;
        let _kit = self.kit_lock();
        let (side, have) = self.account_log()?;
        let device = self.side_device(side)?;
        if id_eth::owner_address(have.state()) != Some(wallet) {
            return Ok(0);
        }
        let shown = self.shown_or_caught_up(side, &have)?;
        let own = device_public(&device);
        let longer = held.filter(|held| {
            held.id() == have.id()
                && held.entries().len() > have.entries().len()
                && held.entries().starts_with(have.entries())
                && held.state().keys.contains_key(&own)
                && id_eth::owner_address(held.state()) == Some(wallet)
        });
        let log = match longer {
            Some(longer) => {
                self.keep_longer(side, &longer)?;
                longer
            }
            None => have,
        };
        // No email code lets a computer into a wallet account.
        Ok(self.tell_joins(side, (shown, &own), &log, &[], tell)?)
    }
}

/// A digest from its lowercase hexadecimal text.
fn from_hex(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in bytes.chunks(2).enumerate() {
        let text = std::str::from_utf8(pair).ok()?;
        out[i] = u8::from_str_radix(text, 16).ok()?;
    }
    Some(out)
}

fn device_public(device: &id_keys::StoredKey) -> PublicKey {
    id_core::Signer::public_key(device)
}
