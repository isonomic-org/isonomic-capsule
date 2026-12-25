// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Asking for Touch ID, or the Mac's password, through LocalAuthentication.
//!
//! The policy is `LAPolicyDeviceOwnerAuthentication`: Touch ID where the
//! Mac has it and the person enrolled a finger, with "Use Password…" as
//! the way out; the login password on a Mac without Touch ID, or once
//! Touch ID is locked after too many tries. The system draws the question;
//! the engine only gives the reason and waits for the answer.
//!
//! The answer comes on a queue of the framework's own, so it is sent back
//! over a channel and this call blocks until then. The context is kept
//! alive meanwhile: dropping it would cancel the question.

use std::sync::mpsc;
use std::sync::Mutex;

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_foundation::{NSError, NSString};
use objc2_local_authentication::{LAContext, LAError, LAErrorDomain, LAPolicy};

use crate::presence::{la_answer, la_code, reason_or_default, Presence, PresenceError};

/// The Mac's own way to ask.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacPresence;

impl Presence for MacPresence {
    fn confirm(&self, reason: &str) -> Result<(), PresenceError> {
        let policy = LAPolicy::DeviceOwnerAuthentication;
        // SAFETY: a plain allocation of the framework's class.
        let context = unsafe { LAContext::new() };
        // SAFETY: the policy is one of the framework's own values.
        if let Err(error) = unsafe { context.canEvaluatePolicy_error(policy) } {
            return Err(unavailable(&error));
        }
        let (send, answer) = mpsc::channel::<Result<(), PresenceError>>();
        // The block is called once, on the framework's queue; the sender
        // is taken out the first time.
        let send = Mutex::new(Some(send));
        let reply = RcBlock::new(move |ok: Bool, error: *mut NSError| {
            let said = if ok.as_bool() {
                Ok(())
            } else {
                // SAFETY: the framework passes a valid error, or none.
                match unsafe { error.as_ref() } {
                    Some(error) => Err(refusal(error)),
                    None => Err(PresenceError::Refused),
                }
            };
            let taken = send.lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(send) = taken {
                let _ = send.send(said);
            }
        });
        let reason = NSString::from_str(reason_or_default(reason));
        // SAFETY: the reason is not empty, and the block only sends on a
        // channel, which may be done from any thread.
        unsafe { context.evaluatePolicy_localizedReason_reply(policy, &reason, &reply) };
        let said = answer.recv().unwrap_or_else(|_| {
            Err(PresenceError::Unavailable(
                "the system gave no answer".into(),
            ))
        });
        drop(context);
        said
    }
}

/// What a failed question means for the person. Only an error of
/// LocalAuthentication's own domain is read by its code; any other is
/// passed on as it is.
fn refusal(error: &NSError) -> PresenceError {
    // SAFETY: a constant the framework defines, read only.
    let ours = *error.domain() == *unsafe { LAErrorDomain };
    ours.then(|| la_answer(error.code()))
        .flatten()
        .unwrap_or_else(|| unavailable(error))
}

// The codes read in `la_answer` are the framework's.
const _: () = {
    assert!(LAError::AuthenticationFailed.0 == la_code::AUTHENTICATION_FAILED);
    assert!(LAError::UserCancel.0 == la_code::USER_CANCEL);
    assert!(LAError::UserFallback.0 == la_code::USER_FALLBACK);
    assert!(LAError::SystemCancel.0 == la_code::SYSTEM_CANCEL);
    assert!(LAError::AppCancel.0 == la_code::APP_CANCEL);
};

fn unavailable(error: &NSError) -> PresenceError {
    PresenceError::Unavailable(error.localizedDescription().to_string())
}
