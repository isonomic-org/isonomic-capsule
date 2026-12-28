// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with an email code: the person's key log and this computer's
//! keys. The requests and the checks on every answer are the identity
//! library's (`iam_email_login`); a [`Service`] carries the bytes.
//!
//! **A new address** ([`Person::email_create`]) keeps this computer's ID.
//! One entry, signed by this computer's rotation key, commits the sign-in
//! service's managed key beside a fresh rotation key. The service takes the
//! log before it is written here, so a refusal changes nothing. If its
//! answer is lost, the next sign-in finds the account with this computer in
//! it and takes the service's copy, which goes on from the log kept here.
//!
//! **An address with an account** ([`Person::email_join`]) puts this
//! computer in that account. While no app has data under its own ID, that
//! ID is set aside, never deleted and never merged, as for a recovery kit,
//! and the device key stays the one the code was asked for with. Once apps
//! have data under it, the own ID stays as it is and the account is joined
//! beside it, with a key of its own (`beside`): the code is then asked for
//! with that key ([`SignInKey::Beside`]).
//!
//! **Which key asks** ([`Person::email_sign_in_key`]): on a computer in
//! use whose own ID is in no email account, the first code is asked for
//! with the key made for an account beside it, so the own ID's key asks
//! for an address only to make it that address's account. A new address
//! then takes one more code, asked for with the own ID's key
//! ([`EmailError::OwnCode`]).
//!
//! **The address of this very ID** ([`Person::email_join`] too) signs in
//! again when the account's record here was lost, and after the recovery
//! kit brought the ID to this computer. The kit's entry takes the managed
//! key out, so the service is told, forgets the account, and has it anew.
//!
//! `identity/email-login.json` says which managed key is the service's,
//! since the log cannot (`email_login`).

use iam_account::managed::{commit_managed_entry, commitment, has_managed};
use iam_account::Reach;
use iam_email_login::{Challenge, Client, Held, LoginError, Refusal, Service};
use id_core::log::{Commitment, Log};
use id_core::{Digest, KeyAlg, PrincipalId, Signer};
use id_keys::StoredKey;

use super::beside::{Side, SignInKey};
use super::{key, IdentityError, LinkError, Person};

/// The label of the rotation key an account commits when this computer
/// joins it.
pub(super) const JOINED_ROTATION: &str = "device-rotation-joined";

/// Why an email sign-in did not finish. Nothing was changed here.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EmailError {
    #[error("{0}")]
    Login(LoginError),
    /// Signed out here, its ID is still that account's.
    #[error(
        "This computer belongs to an account you sign in to with another email. Sign in with \
         that one. Nothing was changed."
    )]
    OtherAccount,
    #[error("This computer's Isonomic ID is linked to a wallet. Sign in with that wallet.")]
    Wallet,
    /// Only an account a wallet owns adds an email this way.
    #[error("Only an account you sign in to with a wallet can add an email here.")]
    NoWallet,
    /// The address belongs to an account a wallet owns.
    #[error(
        "This email belongs to an account you sign in to with a wallet. Sign in with that \
         wallet."
    )]
    WalletAccount,
    /// Joining would leave the apps' data behind, so the next step is one
    /// that keeps it: this computer on its own, or an account of its own.
    #[error(
        "This computer already has apps or chats of its own, so it can't join that account. \
         Nothing was changed. Keep using this computer on its own, or sign in with an email or \
         wallet that has no account yet to give it an account of its own."
    )]
    InUse,
    /// The account is joined beside this computer's own ID, with a key of
    /// its own, and the code was asked for with the own ID's key.
    #[error(
        "This computer already has apps or chats of its own. It keeps them under its own \
         Isonomic ID and joins your account with a key of its own, so it needs one more code. \
         Ask for a new code, then type it."
    )]
    NewCode,
    /// The address has no account, so this computer's own ID becomes
    /// its account, and the code was asked for with a key made for an
    /// account beside it.
    #[error(
        "This computer already has apps or chats of its own. Your new account keeps them, and \
         it needs one more code to be made. Ask for a new code, then type it."
    )]
    OwnCode,
    /// The identity library found a key in both identities.
    #[error(
        "This computer's own Isonomic ID and that account share a key, so this computer can't \
         join it beside its own ID. Nothing was changed."
    )]
    SharedKey,
    /// The account is this computer's own ID: it signs in, it doesn't join.
    #[error(
        "That account is this computer's own Isonomic ID. Sign in with it instead. Nothing was \
         changed."
    )]
    SameId,
    #[error(
        "Isonomic couldn't check this computer's data, so nothing was changed. Try again in a \
         moment."
    )]
    Unchecked,
    /// The account's log and the one here disagree, or this computer was
    /// taken out of it.
    #[error("This computer can't sign in to that account again. Nothing was changed.")]
    Apart,
    #[error(
        "Your computer's key store doesn't have the key that changes your Isonomic ID, so you \
         can't sign in with it. Nothing was changed."
    )]
    NoRotationKey,
    /// The entry was refused by the identity library.
    #[error(
        "The sign-in couldn't be added to your Isonomic ID's record ({0}). Nothing was changed."
    )]
    Entry(String),
    /// Joining failed, and this computer's own ID is not all back.
    #[error(
        "Isonomic couldn't finish joining your account ({cause}). This computer's own Isonomic \
         ID is kept in {aside}; none of it was deleted. Restart Isonomic to put it back."
    )]
    NotPutBack { cause: String, aside: String },
    #[error(transparent)]
    Identity(#[from] IdentityError),
}

impl EmailError {
    /// The key the next code is to be asked for with, where this error says
    /// the sign-in needs one more code.
    pub fn next_code(&self) -> Option<SignInKey> {
        match self {
            Self::NewCode => Some(SignInKey::Beside),
            Self::OwnCode => Some(SignInKey::Own),
            _ => None,
        }
    }
}

impl From<LoginError> for EmailError {
    fn from(e: LoginError) -> Self {
        match e {
            LoginError::OwnerWallet => Self::Wallet,
            LoginError::WalletAccount(_) => Self::WalletAccount,
            e => Self::Login(e),
        }
    }
}

impl Person {
    /// The log to sign in with: this computer's, linked to no wallet.
    pub(super) fn own_log(&self) -> Result<Log, EmailError> {
        self.finish_stopped()?;
        let log = self
            .read()?
            .ok_or_else(|| IdentityError::Unreadable("it is gone".into()))?;
        let bound = id_eth::bound_address(log.state());
        if bound.is_some() || self.wallet_claimed(&log)?.is_some() {
            return Err(EmailError::Wallet);
        }
        Ok(log)
    }

    /// This computer is in no account: its own ID is none, and none is
    /// joined beside it.
    pub(super) fn in_no_account(&self) -> Result<(), EmailError> {
        let beside = self.account_side()? != Side::Own;
        match beside || self.email_login_of(Side::Own)?.is_some() {
            true => Err(EmailError::OtherAccount),
            false => Ok(()),
        }
    }

    /// Make the person's ID the account of the address `challenge` was
    /// verified for, the code having been asked for with `with`. The
    /// address has no account yet. [`EmailError::OwnCode`] says the code
    /// was not asked for with the own ID's key, and one that is makes it.
    pub fn email_create(
        &self,
        service: &mut dyn Service,
        (challenge, with): (&Challenge, SignInKey),
    ) -> Result<PrincipalId, EmailError> {
        let (_, device) = self.signer()?;
        let _kit = self.kit_lock();
        let log = self.own_log()?;
        self.in_no_account()?;
        if with != SignInKey::Own {
            return Err(EmailError::OwnCode);
        }
        self.create(service, challenge, &device, log)
    }

    /// Commit the service's managed key in `log`, this computer's own, and
    /// keep it once the service has it. The kit's lock is held.
    fn create(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
        device: &dyn Signer,
        mut log: Log,
    ) -> Result<PrincipalId, EmailError> {
        let client = Client::new(device, Reach::default());
        let backend = self.backend()?;
        let rotation = self.rotation_key(&backend, &log).map_err(|e| match e {
            LinkError::Identity(e) => EmailError::Identity(e),
            _ => EmailError::NoRotationKey,
        })?;
        let managed = client.new_account(service, challenge, &log, self.now())?;
        let spent = rotation.public_key().fingerprint();
        let fresh = key(
            &backend.keys,
            &self.label(&format!("device-rotation-{}", log.state().seq + 1)),
            KeyAlg::P256,
        )?;
        let mut next: Vec<Commitment> = log.state().next.clone();
        next.retain(|c| c.key != spent);
        next.push(Commitment::device(&fresh.public_key()));
        next.push(commitment(managed));
        let at = self.now().max(log.state().at);
        let checks = crate::directory::checks();
        commit_managed_entry(&mut log, managed, next, at, &rotation, &checks)
            .map_err(|e| EmailError::Entry(e.to_string()))?;
        // Kept before the service is asked: if its answer is lost, it may
        // hold a log that goes on from this one, and no wallet may take
        // the ID the other way (`email_claimed`).
        let before = std::fs::read(self.email_file(Side::Own)).ok();
        let known = self.email_login_of(Side::Own)?.is_some();
        self.keep_managed(&log, &managed)?;
        let registered = client.register(service, challenge, &log, managed, self.now());
        if let Err(e) = registered {
            // Only an answer that never came, or can't be read, leaves the
            // service holding it, maybe. An account known before stays so.
            let maybe = matches!(e, LoginError::Unreachable | LoginError::BadAnswer);
            if known || !maybe {
                self.unclaim(before);
            }
            return Err(e.into());
        }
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

    /// The service does not have it: what the file said before stands.
    fn unclaim(&self, before: Option<Vec<u8>>) {
        let undone = match before {
            Some(before) => crate::files::write_whole(&self.email_file(Side::Own), &before),
            None => std::fs::remove_file(self.email_file(Side::Own)),
        };
        if let Err(e) = undone {
            capsule_core::log::line(&format!(
                "identity: an email sign-in that failed was not forgotten ({e})"
            ));
        }
    }

    /// Put this computer in the account `held`, which the address `email`
    /// that `challenge` was verified for signs in to, the code having been
    /// asked for with `with`. Gives the account's ID. While no app has data
    /// here it is the person's from here on; otherwise it is joined beside
    /// the own ID, which stays the person's.
    pub(crate) fn email_join(
        &self,
        service: &mut dyn Service,
        (challenge, email, with): (&Challenge, &iam_account::Email, SignInKey),
        held: &Held,
    ) -> Result<PrincipalId, EmailError> {
        if with == SignInKey::Beside {
            return self.email_join_beside(service, challenge, email, held);
        }
        let (_, device) = self.signer()?;
        let _kit = self.kit_lock();
        let own = self.own_log()?;
        if held.log.id() == own.id() {
            return self.sign_in_again(service, challenge, &device, own, held);
        }
        self.in_no_account()?;
        if self.in_use()? {
            // Checked before a second code is asked for.
            let joining = super::beside::Joining::Email {
                email,
                managed: held.managed,
            };
            super::beside::may_stand_beside(&own, &held.log, &joining)?;
            return Err(EmailError::NewCode);
        }
        let (log, managed) = self.let_in(service, challenge, held, (Side::Own, &device))?;
        // An app may have been approved while the service answered.
        self.unused()?;
        self.become_account(&own, &log, Some(&managed))?;
        Ok(log.id().clone())
    }

    /// `held`'s log and managed key with `device`, this computer's key on
    /// `side`, in it: as the service has them if it let this computer in
    /// before and the answer was lost or not kept, else joined now by the
    /// code `challenge`, committing `side`'s rotation key.
    pub(super) fn let_in(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
        held: &Held,
        (side, device): (Side, &StoredKey),
    ) -> Result<(Log, Digest), EmailError> {
        if held.log.state().keys.contains_key(&device.public_key()) {
            return Ok((held.log.clone(), held.managed));
        }
        let first = self.join_rotation(side)?.public_key().fingerprint();
        let client = Client::new(device, Reach::default());
        let joined = client.join(service, challenge, held, first, None, self.now())?;
        Ok((joined.log, joined.managed))
    }

    /// No app has data under this computer's ID.
    pub(super) fn unused(&self) -> Result<(), EmailError> {
        match self.in_use()? {
            false => Ok(()),
            true => Err(EmailError::InUse),
        }
    }

    /// The account is this computer's own ID already.
    fn sign_in_again(
        &self,
        service: &mut dyn Service,
        challenge: &Challenge,
        device: &dyn Signer,
        own: Log,
        held: &Held,
    ) -> Result<PrincipalId, EmailError> {
        let (here, there) = (own.entries(), held.log.entries());
        let inside = held.log.state().keys.contains_key(&device.public_key());
        if inside && there.starts_with(here) {
            // The answer that said so was lost, or the account's record
            // here was: the service's copy goes on from the log here.
            self.write(&held.log)?;
            self.keep_managed(&held.log, &held.managed)?;
            let _ = self.logs.accept(there);
            return Ok(own.id().clone());
        }
        if !here.starts_with(there) {
            return Err(EmailError::Apart);
        }
        // The log went on here: the recovery kit brought the ID back.
        let client = Client::new(device, Reach::default());
        match client.update(service, &own, &own, self.now()) {
            Ok(true) if has_managed(own.state(), &held.managed) => {
                self.keep_managed(&own, &held.managed)?;
                Ok(own.id().clone())
            }
            Ok(true) => Err(EmailError::Apart),
            // The kit took the managed key out, now or in a call whose
            // answer was lost: the address is free for this ID again.
            Ok(false) | Err(LoginError::Refused(Refusal::NoAccount)) => {
                self.create(service, challenge, device, own)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Set this computer's unused ID aside and keep the account's log as
    /// the person's: all of it, or the own ID is back. `managed` is the
    /// sign-in service's key, for an email account.
    pub(super) fn become_account(
        &self,
        own: &Log,
        log: &Log,
        managed: Option<&Digest>,
    ) -> Result<(), EmailError> {
        let generation = self.generation();
        let stamp = registry::check::stamp(self.now());
        let aside = self.set_aside(&stamp, log.id().as_str()).map_err(|e| {
            let cause = e.cause.to_string();
            match e.back {
                None => EmailError::Identity(IdentityError::Save(cause)),
                Some(_) => EmailError::NotPutBack {
                    cause,
                    aside: e.to.display().to_string(),
                },
            }
        })?;
        capsule_core::log::line(&format!(
            "identity: the unused ID {} was set aside in {} for the account signed in to",
            own.id(),
            aside.display()
        ));
        // The keys in use keep their labels, so what says which they are
        // comes first; the log last, since it is what makes a stopped join
        // count as done.
        let labels = format!("generation {generation}\n");
        let written = crate::files::write_whole(&self.keys_file(), labels.as_bytes())
            .map_err(|e| IdentityError::Save(e.to_string()))
            .and_then(|()| managed.map_or(Ok(()), |key| self.keep_managed(log, key)))
            .and_then(|()| self.write(log));
        if let Err(e) = written {
            return Err(match self.put_back(&aside) {
                Ok(()) => e.into(),
                Err(_) => EmailError::NotPutBack {
                    cause: e.cause(),
                    aside: aside.display().to_string(),
                },
            });
        }
        let _ = self.logs.accept(log.entries());
        *self.known.lock().unwrap_or_else(|p| p.into_inner()) = Some(log.id().clone());
        self.unmark();
        Ok(())
    }

    /// When the account's ID was made, in Unix seconds: the own ID's, or
    /// the one joined beside it.
    pub fn made_at(&self) -> Result<Option<u64>, IdentityError> {
        let first = |log: Log| {
            let entry = log.entries().first()?.payload().to_vec();
            let entry: id_core::log::Entry = id_core::from_cbor(&entry).ok()?;
            Some(entry.at)
        };
        let side = self.account_side()?;
        Ok(self.read_side(side)?.and_then(first))
    }
}
