// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the person reads when the sign-in service said no to an email
//! step, or did not answer.

use iam_email_login::{LoginError, Refusal};
use isonomic_proto::{ErrorCode, WireError};

use super::{error, refused, start_again};

/// What the person reads when the service said no or did not answer.
pub(super) fn login(e: LoginError) -> WireError {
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
