// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet account changes or removes the email address it added
//! (`account.email_change_*`, `account.email_remove`).
//!
//! Changing sends a code to the new address and one to the address the
//! account has. The engine checks both: the current address's code must
//! still find this account, and the new address must have no account of
//! its own. The new one is then registered with the sign-in service (`add`),
//! which changes the account's address for it, and kept here.
//!
//! Removing tells the service, so a code to the address finds the account
//! no more, and forgets it here. The wallet stays the way to sign in.
//!
//! An email account, and the built-in wallet made with an email, are kept
//! by the service with their email: removing it is refused, since it is
//! their only way to sign in, and the service has no way to change it yet.

use iam_account::Email;
use iam_email_login::{LoginError, Refusal};
use identity::{EmailError, SignInKey};
use isonomic_proto::account as wire;
use isonomic_proto::{ErrorCode, WireError};

use super::{address, code_of, error, name, refused, start_again, under_way, Emails, Purpose};
use crate::keeper::Keeper;
use crate::record::Record;

/// What the person reads removing the email that is the only way in.
const ONLY_WAY: &str = "The email is this account's only way to sign in. Link a wallet first.";
const NO_EMAIL: &str = "Your account has no email on this computer.";
const CHANGED_ELSEWHERE: &str =
    "Your account's email was changed on another computer, so this computer no longer shows it. \
     Nothing else was changed.";

/// What an account kept by the service with its email answers a change:
/// the call as an engine without it answers.
fn change_not_served() -> WireError {
    error(
        ErrorCode::UnknownMethod,
        "this engine does not change an email account's address yet",
    )
}

/// A wrong code to the address the account has, told apart from one to the
/// new address.
fn old_code_wrong(e: WireError) -> WireError {
    match e.code {
        ErrorCode::CodeWrong => WireError::new(
            e.code,
            e.message
                .replacen("That code", "The code sent to your current email", 1),
        ),
        _ => e,
    }
}

impl Emails {
    /// The wallet account this computer is signed in to and the address it
    /// added, if any; otherwise why not. `kept_by_service` is the answer
    /// for an account the service keeps with its email.
    fn wallet_email(
        &self,
        kept_by_service: fn() -> WireError,
    ) -> Result<(Record, Email), WireError> {
        let (account, kept) = self.wallet_account(|keeper| match keeper {
            Keeper::Service => kept_by_service(),
            _ => refused(NO_EMAIL),
        })?;
        let email = account.email.ok_or_else(|| refused(NO_EMAIL))?;
        let email = Email::parse(&email).map_err(|_| refused(NO_EMAIL))?;
        Ok((kept, email))
    }

    /// Send a code to `email` and one to the address the account has, to
    /// change it for `email`. Answers the new address's challenge.
    pub(crate) fn change_begin(&self, email: &str) -> Result<wire::Challenge, WireError> {
        let (_, old) = self.wallet_email(change_not_served)?;
        let email = address(email)?;
        if email == old {
            return Err(refused("That is your account's email already."));
        }
        let mut slot = self.pending();
        let challenge = self.send(&email, SignInKey::Account)?;
        let old = self.send(&old, SignInKey::Account)?;
        let mut sent = under_way(
            &mut slot,
            challenge,
            email,
            Purpose::Change { old, proven: false },
        );
        sent.expires_at = sent.expires_at.min(old.expires_at);
        sent.resend_at = sent.resend_at.max(old.resend_at);
        Ok(sent)
    }

    /// Check both codes and change the account's address. The code to the
    /// address the account has is checked first, and once right is not
    /// asked again; once both are right the change is spent, whether the
    /// address changes or not.
    pub(crate) fn change_finish(
        &self,
        challenge: &str,
        new_code: &str,
        old_code: &str,
    ) -> Result<(), WireError> {
        let _turn = self.accounts.chain.turn();
        let (kept, _) = self.wallet_email(change_not_served)?;
        let (new_code, old_code) = (code_of(new_code)?, code_of(old_code)?);
        let mut slot = self.pending();
        let (old, proven) = match slot.as_ref().map(|p| (name(&p.challenge), &p.purpose)) {
            Some((named, Purpose::Change { old, proven })) if named == challenge => (*old, *proven),
            _ => return Err(start_again()),
        };
        let mut service = (self.connect)();
        if !proven {
            let identity = &self.accounts.identity;
            let ours = identity.email_is_ours(&mut *service, &old, &old_code);
            if !self.checked(&mut slot, ours).map_err(old_code_wrong)? {
                *slot = None;
                return Err(self.changed_elsewhere(&kept));
            }
            if let Some(Purpose::Change { proven, .. }) = slot.as_mut().map(|p| &mut p.purpose) {
                *proven = true;
            }
        }
        self.register(&mut slot, &mut *service, &new_code, &kept.id, "changed on")
    }

    /// Remove the address the account has. A code under way for it ends.
    pub(crate) fn remove(&self) -> Result<(), WireError> {
        let _turn = self.accounts.chain.turn();
        let (kept, email) = self.wallet_email(|| refused(ONLY_WAY))?;
        let identity = &self.accounts.identity;
        match identity.email_remove(&mut *(self.connect)(), &email) {
            Ok(_) => {}
            Err(EmailError::Login(LoginError::Refused(Refusal::HasAccount))) => {
                return Err(self.changed_elsewhere(&kept))
            }
            Err(e) => return Err(self.wire_behind(e)),
        }
        *self.pending() = None;
        self.keep_address(&kept.id, None, "removed from")
    }

    /// The address kept here is not the account's any more: forget it.
    fn changed_elsewhere(&self, kept: &Record) -> WireError {
        match self.keep_address(&kept.id, None, "changed on") {
            Ok(()) => refused(CHANGED_ELSEWHERE),
            Err(e) => e,
        }
    }
}
