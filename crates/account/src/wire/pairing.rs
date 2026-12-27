// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A phone wallet paired by QR code, on the wire: `wallet_pair_begin`,
//! `wallet_pair_status` and `wallet_pair_cancel` over the engine's phone
//! sign-in ([`crate::phone`]). Only the names change here; the rules are
//! the phone sign-in's.
//!
//! Without a WalletConnect project ID set, `begin` is `service_unreachable`:
//! the relay can't be asked, as when it can't be reached.

use isonomic_proto::account::{PairingPurpose, PairingState, PairingStep, WalletPairing};
use isonomic_proto::{ErrorCode, Reply, WireError};

use super::{kind, Inner};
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
            PhoneStatus::Done { account, wallet } => {
                let made = self.accounts.identity.made_at().ok().flatten();
                let account = self.account(account.address, kind(account.way), made);
                PairingState::Done { account, wallet }
            }
            PhoneStatus::Declined => PairingState::Declined,
            PhoneStatus::Expired => PairingState::Expired,
            PhoneStatus::Refused { why } => PairingState::Refused { why },
        }
    }
}
