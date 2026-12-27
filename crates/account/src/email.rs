// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with an email code: `begin` sends one, `verify` checks it,
//! and `create` or `join` finishes. One sign-in is under way at a time; it
//! is kept in memory only, so an engine started again starts it over.
//!
//! Every call blocks, on the key store and on the service. Nothing here
//! logs an address or a code.

use std::sync::{Arc, Mutex, MutexGuard};

use iam_account::Email;
use iam_email_login::{Challenge, Code, Held, LoginError, Refusal, Service, Verified};
use identity::EmailError;
use isonomic_proto::account::{self as wire, EmailOutcome, EmailVerified};
use isonomic_proto::{ErrorCode, WireError};

use crate::keeper::Keeper;
use crate::record::{self, Record};
use crate::service::Connect;
use crate::{AccountError, Accounts, Way};

mod add;
mod change;

/// What a code under way is for.
enum Purpose {
    SignIn,
    /// Adding the address to a wallet account (`add`).
    Add,
    /// Changing a wallet account's address for this one (`change`): `old`
    /// is the code sent to the address it has, and `proven` whether it was
    /// right (the service ends it then).
    Change {
        old: Challenge,
        proven: bool,
    },
}

/// The email sign-in, or the step on a wallet account's address, under way.
struct Pending {
    challenge: Challenge,
    email: Email,
    found: Option<Verified>,
    purpose: Purpose,
}

impl Pending {
    fn signing_in(&self) -> bool {
        matches!(self.purpose, Purpose::SignIn)
    }
}

/// Signing in with an email code, on `accounts`'s computer.
pub struct Emails {
    accounts: Arc<Accounts>,
    connect: Connect,
    pending: Mutex<Option<Pending>>,
}

fn error(code: ErrorCode, message: impl Into<String>) -> WireError {
    WireError::new(code, message)
}

/// Refused unless this computer is signed in to no account, here or on a
/// chain: a sign-in, or making an account, starts only then.
pub(crate) fn not_signed_in(accounts: &Accounts) -> Result<(), WireError> {
    match accounts.account() {
        Ok(None) => match crate::chain::claimed(&accounts.root) {
            Ok(false) => Ok(()),
            Ok(true) => Err(refused(EmailError::Wallet)),
            Err(why) => Err(error(ErrorCode::IdentityUnavailable, why)),
        },
        Ok(Some(_)) => Err(refused(AccountError::SignedIn)),
        Err(e) => Err(error(ErrorCode::IdentityUnavailable, e.to_string())),
    }
}

/// An address to add that has an account of its own.
const HAS_AN_ACCOUNT: &str = "This email has an account of its own. Use another address.";
/// This computer's key log is older than the one the sign-in service holds.
const BEHIND: &str = "Another computer changed your account since this one last signed in. \
     Sign in again with your wallet here, then try again.";

fn start_again() -> WireError {
    error(
        ErrorCode::CodeExpired,
        "That code can't be used any more. Ask for a new one.",
    )
}

/// How a challenge is named on the wire.
fn name(challenge: &Challenge) -> String {
    challenge.id.0.iter().map(|b| format!("{b:02x}")).collect()
}

/// An address as the person typed it.
fn address(email: &str) -> Result<Email, WireError> {
    Email::parse(email).map_err(|_| error(ErrorCode::BadRequest, "that is not an email address"))
}

/// A code as the person typed it.
fn code_of(code: &str) -> Result<Code, WireError> {
    Code::parse(code).map_err(|_| error(ErrorCode::BadRequest, "a code is six digits"))
}

/// Keep `challenge`, a code sent to `email`, under way in `slot` for
/// `purpose`; gives it as the wire shows it.
fn under_way(
    slot: &mut Option<Pending>,
    challenge: Challenge,
    email: Email,
    purpose: Purpose,
) -> wire::Challenge {
    let sent = wire::Challenge {
        challenge: name(&challenge),
        email: Some(email.as_str().to_string()),
        expires_at: challenge.expires_at,
        resend_at: challenge.resend_at,
    };
    *slot = Some(Pending {
        challenge,
        email,
        found: None,
        purpose,
    });
    sent
}

/// `answer` to a step on the account's address, ending the step in `slot`
/// unless it can be asked again: a wrong code, or a service that could not
/// be asked (unreachable, or "Only this device" turned on meanwhile).
fn ends<T>(slot: &mut Option<Pending>, answer: Result<T, EmailError>) -> Result<T, EmailError> {
    answer.map_err(|e| {
        let again = matches!(
            e,
            EmailError::Login(
                LoginError::Refused(Refusal::WrongCode(_))
                    | LoginError::Unreachable
                    | LoginError::OnlyThisDevice
            )
        );
        if !again {
            *slot = None;
        }
        e
    })
}

impl Emails {
    pub fn new(accounts: Arc<Accounts>, connect: Connect) -> Self {
        Self {
            accounts,
            connect,
            pending: Mutex::default(),
        }
    }

    fn pending(&self) -> MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Forget the sign-in under way.
    pub(crate) fn clear(&self) {
        *self.pending() = None;
    }

    pub(crate) fn begin(&self, email: &str) -> Result<wire::Challenge, WireError> {
        not_signed_in(&self.accounts)?;
        let email = address(email)?;
        let mut slot = self.pending();
        let challenge = self.send(&email)?;
        Ok(under_way(&mut slot, challenge, email, Purpose::SignIn))
    }

    /// Send a code to `email`.
    fn send(&self, email: &Email) -> Result<Challenge, WireError> {
        self.accounts
            .identity
            .email_begin(&mut *(self.connect)(), email)
            .map_err(|e| self.wire(e))
    }

    pub(crate) fn verify(&self, challenge: &str, code: &str) -> Result<EmailVerified, WireError> {
        not_signed_in(&self.accounts)?;
        let code = code_of(code)?;
        let mut pending = self.pending();
        let pending = pending
            .as_mut()
            .filter(|p| p.signing_in() && name(&p.challenge) == challenge)
            .ok_or_else(start_again)?;
        let found = self
            .accounts
            .identity
            .email_verify(&mut *(self.connect)(), &pending.challenge, &code)
            .map_err(|e| self.wire(e))?;
        let (outcome, address) = match &found {
            Verified::NoAccount => (EmailOutcome::New, None),
            Verified::Account(held) => (
                EmailOutcome::Existing,
                Some(held.log.id().as_str().to_string()),
            ),
        };
        pending.found = Some(found);
        Ok(EmailVerified {
            challenge: challenge.to_string(),
            outcome,
            address,
        })
    }

    /// The address is new: this computer's ID becomes its account, kept
    /// as signed in by `way` (an email, or the built-in wallet with it).
    pub(crate) fn create(&self, challenge: &str, way: Way) -> Result<Record, WireError> {
        self.finish(challenge, way, |found| match found {
            Verified::NoAccount => Ok(None),
            Verified::Account(_) => Err("this email has an account already: join it"),
        })
    }

    /// The address has an account: this computer joins it.
    pub(crate) fn join(&self, challenge: &str) -> Result<Record, WireError> {
        self.finish(challenge, Way::Email, |found| match found {
            Verified::Account(held) => Ok(Some(held)),
            Verified::NoAccount => Err("this email has no account yet: create one"),
        })
    }

    /// Finish the sign-in `challenge` names, joining the account `pick`
    /// gives, or making one if it gives none, kept as signed in by `way`.
    /// Keeps the account before it answers.
    fn finish(
        &self,
        challenge: &str,
        way: Way,
        pick: impl Fn(&Verified) -> Result<Option<&Held>, &'static str>,
    ) -> Result<Record, WireError> {
        let _turn = self.accounts.chain.turn();
        not_signed_in(&self.accounts)?;
        let mut slot = self.pending();
        let pending = slot
            .as_ref()
            .filter(|p| p.signing_in() && name(&p.challenge) == challenge)
            .ok_or_else(start_again)?;
        let found = pending
            .found
            .as_ref()
            .ok_or_else(|| error(ErrorCode::BadRequest, "check the code first"))?;
        let held = pick(found).map_err(|why| error(ErrorCode::BadRequest, why))?;
        let (identity, mut service) = (&self.accounts.identity, (self.connect)());
        let id = match held {
            Some(held) => identity.email_join(&mut *service, &pending.challenge, held),
            None => identity.email_create(&mut *service, &pending.challenge),
        }
        .map_err(|e| self.wire(e))?;
        let kept = Record {
            version: record::VERSION,
            address: id.clone(),
            id,
            wallet: None,
            way,
            email: Some(pending.email.as_str().to_string()),
            on_chain: false,
            signed_in: self.accounts.now(),
        };
        // The code is spent, whatever comes next.
        *slot = None;
        let not_kept = |why: String| {
            error(
                ErrorCode::IdentityUnavailable,
                format!("Isonomic couldn't save your account in its data folder ({why}). Sign in again."),
            )
        };
        record::write(&self.accounts.root, &kept).map_err(not_kept)?;
        // Said to have worked only once it reads back.
        match self.accounts.account() {
            Ok(Some(_)) => Ok(kept),
            Ok(None) => Err(not_kept("it didn't read back".into())),
            Err(e) => Err(not_kept(e.to_string())),
        }
    }

    /// Read the account from the service: keep its longer key log, and
    /// give each computer that joined since the last look to `tell`. Takes
    /// the sign-in's turn, so it never runs beside one finishing.
    pub(crate) fn catch_up(
        &self,
        tell: &mut dyn FnMut(&iam_email_login::NewComputer) -> bool,
    ) -> Result<usize, WireError> {
        let _turn = self.accounts.chain.turn();
        self.accounts
            .identity
            .email_catch_up(&mut *(self.connect)(), tell)
            .map_err(|e| self.wire(e))
    }

    /// The account this computer is signed in to, and its record.
    fn signed_in(&self) -> Result<(crate::Account, Record), WireError> {
        let unavailable = |e: String| error(ErrorCode::IdentityUnavailable, e);
        let signed_in = self
            .accounts
            .account()
            .map_err(|e| unavailable(e.to_string()))?;
        let kept = record::read(&self.accounts.root).map_err(unavailable)?;
        match (signed_in, kept) {
            (Some(account), Some(kept)) => Ok((account, kept)),
            _ => Err(refused("You aren't signed in on this computer.")),
        }
    }

    /// The wallet account this computer is signed in to, and its record.
    /// `otherwise` answers for an account no wallet owns, by who keeps it.
    /// An account on a chain is refused: its key log binds no wallet.
    fn wallet_account(
        &self,
        otherwise: impl FnOnce(Keeper) -> WireError,
    ) -> Result<(crate::Account, Record), WireError> {
        let (account, kept) = self.signed_in()?;
        match account.keeper() {
            Keeper::Wallet if kept.on_chain => Err(refused(EmailError::NoWallet)),
            Keeper::Wallet => Ok((account, kept)),
            other => Err(otherwise(other)),
        }
    }

    /// The service's answer to a step on the account's address, ending
    /// the step in `slot` unless it can be asked again (`ends`).
    fn checked<T>(
        &self,
        slot: &mut Option<Pending>,
        answer: Result<T, EmailError>,
    ) -> Result<T, WireError> {
        ends(slot, answer).map_err(|e| self.wire(e))
    }

    /// Check `code` to the new address the step in `slot` is for, then
    /// register it with the account of `id` at the sign-in service and keep
    /// it here; `done` says what that did, for the person. Once the code is
    /// right it is not asked again, and the step is spent once the service
    /// answers, whether the address is registered or not: an answer that
    /// didn't come can be asked for again with the same step.
    fn register(
        &self,
        slot: &mut Option<Pending>,
        service: &mut dyn Service,
        code: &Code,
        id: &str,
        done: &str,
    ) -> Result<(), WireError> {
        let identity = &self.accounts.identity;
        let pending = slot.as_ref().ok_or_else(start_again)?;
        if pending.found.is_none() {
            let found = identity.email_verify(service, &pending.challenge, code);
            let found = self.checked(slot, found)?;
            if let Verified::Account(_) = found {
                *slot = None;
                return Err(refused(HAS_AN_ACCOUNT));
            }
            let pending = slot.as_mut().ok_or_else(start_again)?;
            pending.found = Some(found);
        }
        let pending = slot.as_ref().ok_or_else(start_again)?;
        let added = identity.email_add(service, &pending.challenge);
        ends(slot, added).map_err(|e| self.wire_behind(e))?;
        let pending = slot.take().ok_or_else(start_again)?;
        self.keep_address(id, Some(&pending.email), done)
    }

    /// What the person reads when the service said no, where it refused
    /// this computer's key log as older than one another computer sent.
    fn wire_behind(&self, e: EmailError) -> WireError {
        match e {
            EmailError::Login(LoginError::Refused(Refusal::NotAContinuation)) => refused(BEHIND),
            e => self.wire(e),
        }
    }

    fn wire(&self, e: EmailError) -> WireError {
        match e {
            EmailError::Login(e) => login(e),
            EmailError::Identity(e) => error(ErrorCode::IdentityUnavailable, e.to_string()),
            e @ EmailError::NotPutBack { .. } => {
                error(ErrorCode::IdentityUnavailable, e.to_string())
            }
            other => refused(other),
        }
    }
}

fn refused(why: impl std::fmt::Display) -> WireError {
    error(ErrorCode::AccountRefused, why.to_string())
}

/// What the person reads when the service said no or did not answer.
fn login(e: LoginError) -> WireError {
    let why = match e {
        LoginError::Refused(why) => why,
        LoginError::Unreachable => {
            return error(
                ErrorCode::ServiceUnreachable,
                "Isonomic can't reach the sign-in service. Try again in a moment.",
            )
        }
        LoginError::OnlyThisDevice => {
            return error(
                ErrorCode::RemoteDisabled,
                "Turn off Only this device first.",
            )
        }
        LoginError::DatedAhead => {
            return refused(
                "Your account's record is dated in the future. Check this computer's clock, then \
                 ask for a new code.",
            )
        }
        LoginError::BadCode => return error(ErrorCode::BadRequest, "a code is six digits"),
        LoginError::NotThisAccount | LoginError::Fork | LoginError::Behind => {
            return refused("This computer and the sign-in service disagree about your account.")
        }
        other => {
            capsule_core::log::line(&format!("account: the sign-in service's answer: {other}"));
            return error(
                ErrorCode::ServiceUnreachable,
                "The sign-in service gave an answer Isonomic can't use. Try again in a moment.",
            );
        }
    };
    match why {
        Refusal::WrongCode(left) => error(
            ErrorCode::CodeWrong,
            match left {
                1 => "That code isn't right. 1 try is left.".to_string(),
                left => format!("That code isn't right. {left} tries are left."),
            },
        ),
        Refusal::TooSoon(seconds) => error(
            ErrorCode::RateLimited,
            format!(
                "A code was just sent. Ask for another in {} seconds.",
                seconds.max(1)
            ),
        ),
        Refusal::TooManyCodes => error(
            ErrorCode::RateLimited,
            "Too many codes were sent to this address. Try again in an hour.",
        ),
        Refusal::TooManyComputers => error(
            ErrorCode::RateLimited,
            "Too many computers signed in to this account today. Try again tomorrow.",
        ),
        Refusal::BadEmail => error(ErrorCode::BadRequest, "that is not an email address"),
        Refusal::TestAddressOnly => error(
            ErrorCode::BadRequest,
            "This is a test sign-in: use an address that ends in .test.",
        ),
        Refusal::Clock => {
            refused("This computer's clock is wrong. Set it, then ask for a new code.")
        }
        Refusal::NeedsApproval | Refusal::BadApproval => refused(
            "This account lets a new computer in only with another of its computers, or its \
             recovery kit.",
        ),
        Refusal::HasAccount => refused("This email or this computer already has an account."),
        Refusal::NoChallenge
        | Refusal::OtherComputer
        | Refusal::NoTriesLeft
        | Refusal::NotVerified
        | Refusal::NoAccount
        | Refusal::NotAContinuation => start_again(),
        // A new code would not help with the rest.
        why => {
            capsule_core::log::line(&format!("account: the sign-in service refused: {why}"));
            refused(format!(
                "The sign-in service can't sign this computer in ({why})."
            ))
        }
    }
}
