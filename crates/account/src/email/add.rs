// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet account adds an email address (`account.email_add_*`): the
//! same code step as signing in, then the address is registered with the
//! account at the sign-in service and kept here (`record::added_email`). A
//! new computer then finds the account with a code to it, and the wallet
//! lets that computer in. The code alone lets no computer in.
//!
//! The sign-in service gives no way to read the address back, so only the
//! computer that added it shows it. On another computer of the account an
//! add is not refused, and the service then changes the address.

use iam_account::Email;
use iam_email_login::{Code, Verified};
use identity::SignInKey;
use isonomic_proto::account as wire;
use isonomic_proto::{ErrorCode, WireError};

use super::{error, name, refused, start_again, Emails, Pending};
use crate::keeper::Keeper;
use crate::record;

/// What the person reads adding an email to the built-in wallet made with
/// the recovery kit alone.
pub(crate) const BUILT_IN_NOT_YET: &str =
    "Adding an email to Isonomic's built-in wallet isn't supported yet. Your recovery kit is \
     its way back.";

impl Emails {
    /// The account this computer is signed in to, if a wallet owns it and
    /// it has no email yet; otherwise why not.
    fn may_add(&self) -> Result<record::Record, WireError> {
        let unavailable = |e: String| error(ErrorCode::IdentityUnavailable, e);
        let signed_in = self
            .accounts
            .account()
            .map_err(|e| unavailable(e.to_string()))?;
        let kept = record::read(&self.accounts.root).map_err(unavailable)?;
        let (Some(account), Some(kept)) = (signed_in, kept) else {
            return Err(refused("You aren't signed in on this computer."));
        };
        if account.email.is_some() {
            return Err(refused(
                "Your account has an email already. Change it instead.",
            ));
        }
        // The built-in wallet's key log binds no wallet to add it to.
        if account.keeper() == Keeper::ThisComputer {
            return Err(refused(BUILT_IN_NOT_YET));
        }
        // Nor does an account on a chain's.
        if account.wallet.is_none() || kept.on_chain {
            return Err(refused(identity::EmailError::NoWallet));
        }
        Ok(kept)
    }

    /// Send a code to `email`, to add it to the account.
    pub(crate) fn add_begin(&self, email: &str) -> Result<wire::Challenge, WireError> {
        self.may_add()?;
        let email = Email::parse(email)
            .map_err(|_| error(ErrorCode::BadRequest, "that is not an email address"))?;
        let mut pending = self.pending();
        let challenge = self
            .accounts
            .identity
            .email_begin(&mut *(self.connect)(), &email, SignInKey::Account)
            .map_err(|e| self.wire(e))?;
        let sent = wire::Challenge {
            challenge: name(&challenge),
            email: Some(email.as_str().to_string()),
            expires_at: challenge.expires_at,
            resend_at: challenge.resend_at,
        };
        *pending = Some(Pending {
            challenge,
            email,
            found: None,
            adding: true,
            key: SignInKey::Account,
        });
        Ok(sent)
    }

    /// Check `code` and add the address to the account. Once the code is
    /// right the challenge is spent, whether the address is added or not.
    pub(crate) fn add_finish(&self, challenge: &str, code: &str) -> Result<(), WireError> {
        let _turn = self.accounts.chain.turn();
        let kept = self.may_add()?;
        let code =
            Code::parse(code).map_err(|_| error(ErrorCode::BadRequest, "a code is six digits"))?;
        let mut slot = self.pending();
        let pending = slot
            .as_ref()
            .filter(|p| p.adding && name(&p.challenge) == challenge)
            .ok_or_else(start_again)?;
        let (identity, mut service) = (&self.accounts.identity, (self.connect)());
        let asked = (&pending.challenge, pending.key);
        let found = identity.email_verify(&mut *service, asked, &code);
        let spent = |e: &identity::EmailError| {
            !matches!(
                e,
                identity::EmailError::Login(iam_email_login::LoginError::Refused(
                    iam_email_login::Refusal::WrongCode(_)
                )) | identity::EmailError::Login(iam_email_login::LoginError::Unreachable)
            )
        };
        let found = match found {
            Ok(found) => found,
            Err(e) => {
                if spent(&e) {
                    *slot = None;
                }
                return Err(self.wire(e));
            }
        };
        let Some(pending) = slot.take() else {
            return Err(start_again());
        };
        if let Verified::Account(_) = found {
            return Err(refused(
                "This email has an account of its own. Use another address.",
            ));
        }
        identity
            .email_add(&mut *service, &pending.challenge)
            .map_err(|e| self.wire(e))?;
        record::keep_added_email(&self.accounts.root, &kept.id, pending.email.as_str()).map_err(
            |why| {
                error(
                    ErrorCode::IdentityUnavailable,
                    format!(
                        "Your email was added to your account, but Isonomic couldn't save it in \
                         its data folder ({why}), so it doesn't show here."
                    ),
                )
            },
        )
    }
}
