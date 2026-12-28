// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A phone wallet paired by QR code, on the wire: `wallet_pair_begin`,
//! `wallet_pair_status` and `wallet_pair_cancel` over the engine's phone
//! sign-in ([`crate::phone`]). Only the names change here; the rules are
//! the phone sign-in's.
//!
//! Without a WalletConnect project ID set, `begin` is `service_unreachable`:
//! the relay can't be asked, as when it can't be reached.

use std::sync::Arc;

use broker::agents::BoxFuture;
use isonomic_proto::account::{PairingPurpose, PairingState, PairingStep, WalletPairing};
use isonomic_proto::{ErrorCode, Reply, WireError};
use tokio::sync::watch;

use super::{kind, Inner};
use crate::phone::sign;
use crate::{PhoneError, PhoneStatus, PhoneStep, Purpose};

fn purpose(purpose: PairingPurpose) -> Result<Purpose, WireError> {
    match purpose {
        PairingPurpose::SignUp => Ok(Purpose::SignUp),
        PairingPurpose::Join => Ok(Purpose::Join),
        PairingPurpose::Link => Ok(Purpose::Link),
        _ => Err(WireError::new(
            ErrorCode::BadRequest,
            "not a pairing this engine knows",
        )),
    }
}

fn not_begun(e: PhoneError) -> WireError {
    let code = match e {
        PhoneError::NotSetUp | PhoneError::Failed(_) => ErrorCode::ServiceUnreachable,
        PhoneError::RemoteOff => ErrorCode::RemoteDisabled,
        PhoneError::SignedIn | PhoneError::NotSignedIn | PhoneError::NotSupported(_) => {
            ErrorCode::AccountRefused
        }
    };
    WireError::new(code, e.to_string())
}

fn gone() -> WireError {
    WireError::new(ErrorCode::CodeExpired, "That pairing expired. Start again.")
}

impl Inner {
    pub(super) async fn pair_begin(&self, asked: PairingPurpose) -> Result<Reply, WireError> {
        let pairing = self.accounts.phone_begin(purpose(asked)?).await;
        let pairing = pairing.map_err(not_begun)?;
        Ok(Reply::WalletPairing(WalletPairing {
            session: pairing.session,
            uri: pairing.uri,
            expires_at: pairing.expires_at,
            computer_name: pairing.computer_name,
            fingerprint: pairing.fingerprint,
        }))
    }

    /// Step `after + 1` of the pairing `session` names, once there is one.
    pub(super) async fn pair_status(
        &self,
        session: &str,
        after: Option<u32>,
    ) -> Result<Reply, WireError> {
        let found = self.accounts.phone_status(session, after).await;
        let PhoneStep { step, state } = found.ok_or_else(gone)?;
        let state = self.state(state);
        Ok(Reply::PairingStep(PairingStep { step, state }))
    }

    fn state(&self, state: PhoneStatus) -> PairingState {
        match state {
            PhoneStatus::Waiting => PairingState::Waiting,
            PhoneStatus::Connected {
                wallet,
                wallet_name,
            } => PairingState::Connected {
                wallet,
                wallet_name,
            },
            PhoneStatus::Signing => PairingState::Signing,
            PhoneStatus::Done { account, wallet } => PairingState::Done {
                account: self.signed_in_as(account.address, kind(account.way)),
                wallet,
            },
            PhoneStatus::Declined => PairingState::Declined,
            PhoneStatus::Expired => PairingState::Expired,
            PhoneStatus::Refused { why } => PairingState::Refused { why },
        }
    }
}

/// A phone wallet asked to sign for something other than a sign-in
/// ([`crate::phone::sign`]), as the wire shows it: the pairing to draw,
/// each step with how many signatures were asked so far, and the answer.
pub struct WireSigning {
    pub pairing: WalletPairing,
    pub steps: watch::Receiver<(PairingStep, u8)>,
    pub answer: BoxFuture<'static, Result<sign::Signed, WireError>>,
}

fn unsigned(end: sign::Unsigned) -> WireError {
    match end {
        sign::Unsigned::Declined => {
            WireError::new(ErrorCode::WalletDeclined, "The phone wallet did not sign.")
        }
        sign::Unsigned::Expired => WireError::new(
            ErrorCode::WalletDeclined,
            "The phone wallet did not sign in time. Try again.",
        ),
        sign::Unsigned::Refused(why) => WireError::new(ErrorCode::WalletDeclined, why),
    }
}

impl super::Wire {
    /// Pair a phone wallet and ask it to sign `message`, `times` times.
    /// The window follows it as a sign-in pairing, and stops it with
    /// `account.wallet_pair_cancel`.
    pub async fn phone_sign(&self, message: Vec<u8>, times: u8) -> Result<WireSigning, WireError> {
        let inner = Arc::clone(&self.0);
        let signing = inner
            .accounts
            .phone_sign(message, times)
            .await
            .map_err(not_begun)?;
        let session = signing.pairing.session.clone();
        let first = PairingStep {
            step: 1,
            state: PairingState::Waiting,
        };
        let (tell, steps) = watch::channel((first, 0));
        let asked = signing.asked;
        tokio::spawn(async move {
            let mut after = 1;
            while let Some(PhoneStep { step, state }) =
                inner.accounts.phone_status(&session, Some(after)).await
            {
                let ended = state.ended();
                let state = inner.state(state);
                if tell
                    .send((PairingStep { step, state }, *asked.borrow()))
                    .is_err()
                    || ended
                {
                    return;
                }
                after = step;
            }
        });
        let answer = signing.answer;
        Ok(WireSigning {
            pairing: WalletPairing {
                session: signing.pairing.session,
                uri: signing.pairing.uri,
                expires_at: signing.pairing.expires_at,
                computer_name: signing.pairing.computer_name,
                fingerprint: signing.pairing.fingerprint,
            },
            steps,
            answer: Box::pin(async move {
                match answer.await {
                    Ok(signed) => signed.map_err(unsigned),
                    Err(_) => Err(unsigned(sign::Unsigned::Declined)),
                }
            }),
        })
    }
}
