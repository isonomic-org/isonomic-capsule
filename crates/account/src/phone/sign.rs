// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A phone wallet asked to sign for something other than a sign-in, such
//! as opening the backups: the same pairing, states and cancel as a
//! sign-in ([`Accounts::phone_status`], [`Accounts::phone_cancel`]), and
//! the signatures handed to whoever asked instead of kept.
//!
//! [`Accounts::phone_sign`] pairs and gives a [`Signing`]: the pairing to
//! draw, how many signatures the wallet was asked for so far, and the
//! answer. The wallet signs one message `times` times as a personal
//! message; what the signatures are worth is the caller's to check. Once
//! answered, the pairing is gone.

use std::sync::Arc;

use tokio::sync::{oneshot, watch};
use walletconnect::Session;

use super::{ended, told_to_stop, Job, PhoneError, PhonePairing, PhoneStatus, Wait, SIGN_WAIT};
use crate::{page, Accounts};

/// The most signatures one pairing asks for.
pub const MOST: u8 = 2;

/// What the wallet signed: its address and each signature, as it gave
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub wallet: [u8; 20],
    pub signatures: Vec<Vec<u8>>,
}

/// Why no signatures came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsigned {
    /// The person refused on the phone, or the pairing was cancelled.
    Declined,
    /// The pairing or a signature ran out.
    Expired,
    /// Plain words for the window.
    Refused(String),
}

/// A pairing under way for signatures.
pub struct Signing {
    pub pairing: PhonePairing,
    /// How many signatures the wallet was asked for so far.
    pub asked: watch::Receiver<u8>,
    /// The answer, once the wallet signed `times` times or the pairing
    /// ended.
    pub answer: oneshot::Receiver<Result<Signed, Unsigned>>,
}

/// What a connected wallet is to sign, and where its answer goes.
pub(super) struct Asked {
    message: Vec<u8>,
    times: u8,
    asked: watch::Sender<u8>,
    answer: oneshot::Sender<Result<Signed, Unsigned>>,
}

impl Asked {
    /// The pairing ended with `end` before the wallet signed. Gives no
    /// state to keep: the answer went to whoever asked.
    pub(super) fn end(self, end: PhoneStatus) -> Option<PhoneStatus> {
        let _ = self.answer.send(Err(unsigned(end)));
        None
    }
}

fn unsigned(end: PhoneStatus) -> Unsigned {
    match end {
        PhoneStatus::Expired => Unsigned::Expired,
        PhoneStatus::Refused { why } if why != connections::loopback::TURNED_DOWN => {
            Unsigned::Refused(why)
        }
        _ => Unsigned::Declined,
    }
}

impl Accounts {
    /// Pair a phone wallet and ask it to sign `message`, `times` times
    /// (1 or [`MOST`]), in place of a pairing under way.
    pub async fn phone_sign(
        self: &Arc<Self>,
        message: Vec<u8>,
        times: u8,
    ) -> Result<Signing, PhoneError> {
        if !(1..=MOST).contains(&times) {
            return Err(PhoneError::Failed(
                "a wallet is asked to sign once or twice".into(),
            ));
        }
        let setup = self.phone.setup.get().ok_or(PhoneError::NotSetUp)?;
        let project = setup.project_id.clone().ok_or(PhoneError::NotSetUp)?;
        self.may_ask().map_err(|_| PhoneError::RemoteOff)?;
        let (_, fingerprint) = self.this_computer().await?;
        let (asked, asked_now) = watch::channel(0);
        let (answer, answered) = oneshot::channel();
        let job = Job::Sign(Asked {
            message,
            times,
            asked,
            answer,
        });
        let pairing = self.propose(setup, &project, fingerprint, job).await?;
        Ok(Signing {
            pairing,
            asked: asked_now,
            answer: answered,
        })
    }
}

/// Ask the connected `wallet` for the signatures and hand them over.
/// Gives a state to keep only if the run was replaced or cancelled first.
pub(super) async fn run(
    accounts: &Arc<Accounts>,
    session: &str,
    asked: Asked,
    wallet: &mut Session,
    wait: &Wait,
    stop: watch::Receiver<bool>,
) -> Option<PhoneStatus> {
    let connected = PhoneStatus::Connected {
        wallet: wallet.account.clone(),
        wallet_name: wallet.wallet_name.clone(),
    };
    if !accounts.phone.push(session, connected) {
        return asked.end(PhoneStatus::Declined);
    }
    let Some(address) = page::hex(&wallet.account).and_then(|a| <[u8; 20]>::try_from(a).ok())
    else {
        let why = "The wallet's address can't be read.".to_string();
        return asked.end(PhoneStatus::Refused { why });
    };
    let mut signatures = Vec::new();
    for n in 1..=asked.times {
        if let Err(why) = accounts.may_ask() {
            return asked.end(PhoneStatus::Refused { why });
        }
        asked.asked.send_replace(n);
        accounts.phone.push(session, PhoneStatus::Signing);
        let signature = tokio::select! {
            signature = wallet.personal_sign(&asked.message, accounts.now()) => signature,
            () = wait(SIGN_WAIT) => return asked.end(PhoneStatus::Expired),
            () = told_to_stop(stop.clone()) => return asked.end(PhoneStatus::Declined),
        };
        match signature {
            Ok(signature) => signatures.push(signature),
            Err(e) => return asked.end(ended(e)),
        }
    }
    let signed = Signed {
        wallet: address,
        signatures,
    };
    let _ = asked.answer.send(Ok(signed));
    None
}
