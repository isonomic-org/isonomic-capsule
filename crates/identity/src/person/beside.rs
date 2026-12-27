// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An account joined beside this computer's own ID.
//!
//! A computer already in use has apps, chats and files under its own ID.
//! When it joins an account that exists, under another ID, that ID stays
//! exactly as it was: `identity/person.log`, its keys and everything made
//! under it are not moved, merged or re-owned, and every app token and
//! grant keeps working. The computer joins with keys made for this account
//! alone, so that no key speaks for both identities and the account learns
//! nothing of the own one. The identity library checks that the two share
//! no key, now and at every newer state of the account
//! (`iam_account::AccountState::join_from_local`).
//!
//! What the account needs is kept apart, in `identity/joined/`:
//!
//! - `account.log`, the account's key log, written last: a join counts as
//!   done once it is there;
//! - `email-login.json`, for an email account, as `identity/` has it for an
//!   own ID that is one, with the address;
//! - `joins-shown.json`, which joins of other computers were told.
//!
//! The keys are the set named in `identity/join-set` (`set <n>`), labelled
//! `capsule/<capsule id>/person/joined-<n>-<what>`: named by the Capsule,
//! never by the account, its address or its email. Signing out moves the
//! folder whole to `identity/joined-left-<n>/` (never deleted), then takes
//! the next set, so a later join never comes in with a key this account
//! has: a set whose records were moved counts as spent even if the next
//! was never written.

use std::path::PathBuf;

use iam_account::{Account, AccountError, AccountState, Email, JoinedFromLocal, Reach};
use id_core::log::Log;
use id_core::{Digest, KeyAlg, PublicKey, Signer};
use id_keys::{KeyHandle, StoredKey};

use super::email::JOINED_ROTATION;
use super::{key, EmailError, IdentityError, Person};
use crate::kit::{app_data, AppData};

/// The folder of an account joined beside the own ID.
pub(crate) const FOLDER: &str = "joined";
/// The account's key log in it.
const LOG: &str = "account.log";
/// Which set of keys is the joined account's (`set <n>`).
const SET: &str = "join-set";

/// Whose records an account call reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    /// This computer's own ID, which is the account or is in none:
    /// `identity/`.
    Own,
    /// An account joined beside it, with the keys of set `n`:
    /// `identity/joined/`.
    Beside(u32),
}

/// Which key an email sign-in is asked with. The sign-in service keeps a
/// code for the key that asked for it, so the key is chosen at the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SignInKey {
    /// This computer's own ID's: to make it an account, or to join one while
    /// no app has data under it.
    #[default]
    Own,
    /// A key made for the account alone: to join it beside the own ID.
    Beside,
    /// The key that signs for the account this computer is in now: the own
    /// ID's, or the one it joined beside it by. To add an address to it.
    Account,
}

/// What kind of account is joined beside, for the identity library's check.
pub(crate) enum Joining<'a> {
    Email { email: &'a Email, managed: Digest },
    Wallet,
}

impl Person {
    fn set_file(&self) -> PathBuf {
        self.root.join("identity").join(SET)
    }

    /// The set `identity/join-set` names, if it names one.
    fn kept_set(&self) -> Option<u32> {
        let text = std::fs::read_to_string(self.set_file()).ok()?;
        text.trim().strip_prefix("set ")?.parse().ok()
    }

    /// Where the records of set `n` go when its account is signed out of.
    fn left_dir(&self, set: u32) -> PathBuf {
        self.root
            .join("identity")
            .join(format!("{FOLDER}-left-{set}"))
    }

    /// The set of keys a join beside uses now: the one `join-set` names,
    /// or a later one if a sign-out moved that set's records and stopped
    /// before it wrote the next.
    pub(crate) fn join_set(&self) -> u32 {
        let kept = self.kept_set().unwrap_or(1);
        (kept..)
            .find(|n| !self.left_dir(*n).exists())
            .unwrap_or(kept)
    }

    /// The folder of `side`'s records.
    pub(crate) fn side_dir(&self, side: Side) -> PathBuf {
        match side {
            Side::Own => self.root.join("identity"),
            Side::Beside(_) => self.root.join("identity").join(FOLDER),
        }
    }

    fn log_file(&self, side: Side) -> PathBuf {
        match side {
            Side::Own => self.file.clone(),
            Side::Beside(_) => self.side_dir(side).join(LOG),
        }
    }

    /// The account's side: beside the own ID once a join kept its log there.
    /// Reads files only.
    pub(crate) fn account_side(&self) -> Result<Side, IdentityError> {
        let side = Side::Beside(self.join_set());
        match std::fs::symlink_metadata(self.log_file(side)) {
            Ok(_) => Ok(side),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Side::Own),
            Err(e) => Err(IdentityError::Unreadable(e.to_string())),
        }
    }

    /// The key log of `side`, if there is one.
    pub(crate) fn read_side(&self, side: Side) -> Result<Option<Log>, IdentityError> {
        match side {
            Side::Own => self.read(),
            Side::Beside(_) => {
                let unreadable =
                    |e: crate::files::FileError| IdentityError::Unreadable(e.to_string());
                let Some(entries) =
                    crate::files::read_log(&self.log_file(side)).map_err(unreadable)?
                else {
                    return Ok(None);
                };
                Log::open(entries, &crate::directory::checks())
                    .map(Some)
                    .map_err(|e| IdentityError::Unreadable(format!("{e:?}")))
            }
        }
    }

    /// The account's side and its key log: the own ID's when no account is
    /// joined beside it.
    pub(crate) fn account_log(&self) -> Result<(Side, Log), IdentityError> {
        let side = self.account_side()?;
        let log = self
            .read_side(side)?
            .ok_or_else(|| IdentityError::Unreadable("it is gone".into()))?;
        Ok((side, log))
    }

    pub(crate) fn write_side(&self, side: Side, log: &Log) -> Result<(), IdentityError> {
        crate::files::write_log(&self.log_file(side), log.entries())
            .map_err(|e| IdentityError::Save(e.to_string()))
    }

    fn beside_label(&self, set: u32, what: &str) -> String {
        self.label_at(1, &format!("joined-{set}-{what}"))
    }

    /// The key `what` of set `set`, made now if there is none. The set is
    /// written down first, so a key made is always found again under the
    /// same label.
    fn beside_key(&self, set: u32, what: &str) -> Result<StoredKey, IdentityError> {
        if self.kept_set() != Some(set) {
            crate::files::write_whole(&self.set_file(), format!("set {set}\n").as_bytes())
                .map_err(|e| IdentityError::Save(e.to_string()))?;
        }
        key(
            &self.backend()?.keys,
            &self.beside_label(set, what),
            KeyAlg::P256,
        )
    }

    /// The key this computer is let into an account on `side` by, made
    /// now if there is none: the own ID's device key, or the set's.
    pub(crate) fn join_device(&self, side: Side) -> Result<StoredKey, IdentityError> {
        match side {
            Side::Own => self.device_key(),
            Side::Beside(set) => self.beside_key(set, "device-signing"),
        }
    }

    /// The rotation key a join on `side` commits, made now if there is
    /// none.
    pub(crate) fn join_rotation(&self, side: Side) -> Result<StoredKey, IdentityError> {
        match side {
            Side::Own => key(
                &self.backend()?.keys,
                &self.label(JOINED_ROTATION),
                KeyAlg::P256,
            ),
            Side::Beside(set) => self.beside_key(set, "device-rotation"),
        }
    }

    /// The key that signs for this computer in the account of `side`.
    pub(crate) fn side_device(&self, side: Side) -> Result<StoredKey, IdentityError> {
        match side {
            Side::Own => self.device_key(),
            Side::Beside(set) => {
                let handle = KeyHandle(self.beside_label(set, "device-signing"));
                StoredKey::open(self.backend()?.keys, handle)
                    .map_err(|e| IdentityError::NoSigningKey(e.to_string()))
            }
        }
    }

    /// The key an email sign-in is asked with. `starting` a sign-in beside,
    /// a log kept beside from before is set aside first: nobody is signed
    /// in when a code is asked for.
    pub(crate) fn email_signer(
        &self,
        key: SignInKey,
        starting: bool,
    ) -> Result<StoredKey, IdentityError> {
        match key {
            SignInKey::Own => Ok(self.signer()?.1),
            SignInKey::Beside => {
                self.get()?;
                if starting {
                    self.leave_stale(None)?;
                }
                self.join_device(Side::Beside(self.join_set()))
            }
            SignInKey::Account => {
                self.get()?;
                self.side_device(self.account_side()?)
            }
        }
    }

    /// Whether an app has data under this computer's own ID. Not known is
    /// an error: nobody's data is judged on a guess.
    pub(crate) fn in_use(&self) -> Result<bool, EmailError> {
        match app_data(&self.root) {
            AppData::None => Ok(false),
            AppData::Some => Ok(true),
            AppData::Unknown => Err(EmailError::Unchecked),
        }
    }

    /// A log kept beside from an earlier join this computer was signed out
    /// of, or left half-way, is set aside before keys are made for another.
    /// It stays only if it is of the account of `again` and that account
    /// has this computer's key in it: the same account signs in again.
    pub(crate) fn leave_stale(&self, again: Option<&Log>) -> Result<(), IdentityError> {
        let side = self.account_side()?;
        if side == Side::Own {
            return Ok(());
        }
        let kept = self.read_side(side)?;
        let device = self.side_device(side).ok().map(|k| k.public_key());
        let same = again.is_some_and(|held| {
            kept.is_some_and(|k| k.id() == held.id())
                && device.is_some_and(|d| held.state().keys.contains_key(&d))
        });
        if !same {
            self.leave_beside()?;
        }
        Ok(())
    }

    /// Keep `account`, which this computer joined by `device`, beside the
    /// own ID `local`, once the identity library says the two may stand side
    /// by side. The address file first, the log last.
    pub(crate) fn keep_beside(
        &self,
        side: Side,
        local: &Log,
        account: &Log,
        joining: &Joining<'_>,
        device: &PublicKey,
    ) -> Result<(), EmailError> {
        beside_check(local, account, joining, device)?;
        if side != Side::Beside(self.join_set()) {
            // Signed out of meanwhile: these keys are not used again.
            return Err(EmailError::Identity(IdentityError::Unavailable(
                "This sign-in has ended. Start again.".into(),
            )));
        }
        if let Joining::Email { email, managed } = joining {
            self.keep_managed_of(side, account, managed, Some(email))?;
        }
        self.write_side(side, account)?;
        let _ = self.logs.accept(account.entries());
        capsule_core::log::line(
            "identity: joined an account beside this computer's own ID, which stays as it was",
        );
        Ok(())
    }

    /// Keep `longer`, a newer state of the account joined beside, if the two
    /// identities still share no key.
    pub(crate) fn keep_beside_longer(&self, side: Side, longer: &Log) -> Result<(), EmailError> {
        let local = self
            .read()?
            .ok_or_else(|| IdentityError::Unreadable("it is gone".into()))?;
        let damaged = || IdentityError::Unreadable("identity/joined/email-login.json".into());
        let kept = self.kept_managed_of(side)?;
        let email = kept
            .as_ref()
            .map(|k| k.address().ok_or_else(damaged))
            .transpose()?;
        let joining = match (&kept, &email) {
            (Some(kept), Some(email)) => Joining::Email {
                email,
                managed: kept.digest().ok_or_else(damaged)?,
            },
            _ => Joining::Wallet,
        };
        let device = id_core::Signer::public_key(&self.side_device(side)?);
        beside_check(&local, longer, &joining, &device)?;
        self.write_side(side, longer)?;
        let _ = self.logs.accept(longer.entries());
        Ok(())
    }

    /// Forget the account joined beside the own ID: its folder is moved whole
    /// to `identity/joined-left-<n>/`, and the next join takes new keys. True
    /// if there was one. The own ID is not touched.
    pub fn leave_beside(&self) -> Result<bool, IdentityError> {
        let set = self.join_set();
        let dir = self.side_dir(Side::Beside(set));
        if !dir.exists() {
            return Ok(false);
        }
        let save = |e: std::io::Error| IdentityError::Save(e.to_string());
        // The records first: a stop before the next set is written leaves
        // this set's records moved, which marks the set spent (`join_set`).
        let identity = self.root.join("identity");
        let to = self.left_dir(set);
        std::fs::rename(&dir, &to).map_err(save)?;
        capsule_core::durable::sync_folder(&identity).map_err(save)?;
        crate::files::write_whole(&self.set_file(), format!("set {}\n", set + 1).as_bytes())
            .map_err(save)?;
        capsule_core::log::line(&format!(
            "identity: the account joined beside this computer's own ID was signed out of; its \
             records are kept in {}",
            to.display()
        ));
        Ok(true)
    }
}

/// The identity library's word on keeping `account`, joined by `device`,
/// beside the own ID `local`: refused when the two share a key, or are one.
pub(crate) fn beside_check(
    local: &Log,
    account: &Log,
    joining: &Joining<'_>,
    device: &PublicKey,
) -> Result<JoinedFromLocal, EmailError> {
    let refused = |e: AccountError| match e {
        AccountError::SharedWithLocal => EmailError::SharedKey,
        AccountError::SameIdentity => EmailError::SameId,
        e => EmailError::Entry(e.to_string()),
    };
    let base = Account::local(account.id().clone());
    let kind = match joining {
        Joining::Email { email, .. } => base.sign_in_with_email((*email).clone()),
        Joining::Wallet => base.connect_wallet(account.state()),
    }
    .map_err(refused)?;
    let state = |account: Account, log: &Log, managed: Option<Digest>| AccountState {
        account,
        log: log.clone(),
        reach: Reach::default(),
        managed_key: managed,
    };
    let managed = match joining {
        Joining::Email { managed, .. } => Some(*managed),
        Joining::Wallet => None,
    };
    let own = state(Account::local(local.id().clone()), local, None);
    own.join_from_local(state(kind, account, managed), device)
        .map_err(refused)
}

/// Whether `local` may join the account of `held` beside it at all, before
/// anything is asked: as [`beside_check`], by a key the account has now.
pub(crate) fn may_stand_beside(
    local: &Log,
    held: &Log,
    joining: &Joining<'_>,
) -> Result<(), EmailError> {
    let Some(listed) = held.state().keys.keys().next() else {
        return Err(EmailError::Apart);
    };
    beside_check(local, held, joining, listed).map(drop)
}

#[cfg(test)]
#[path = "beside_tests.rs"]
mod tests;
