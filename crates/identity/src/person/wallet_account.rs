// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a wallet that may have an account already.
//!
//! A new computer needs the account's key log before the wallet can let it
//! in, so something has to keep the logs of wallet accounts and give them
//! out by the wallet's address: [`WalletLogs`]. Two steps:
//!
//! 1. [`Person::wallet_ask`] looks the wallet up and says what it signs:
//!    the owner message for this computer's own ID when it has no account,
//!    or the message that lets this computer into the one it has.
//! 2. [`Person::wallet_sign_in`] checks the signature, keeps the entry, and
//!    leaves the log with whoever keeps the logs.
//!
//! Joining sets this computer's own ID aside, never deleted and never
//! merged, while no app has data under it, as for an email account
//! (`email`). Once apps have data under it, the own ID stays as it is and
//! the account is joined beside it, by a key of its own (`beside`). The
//! entry that lets a computer in on the wallet's word is a draft of the
//! identity library, which only a test build takes.

use iam_account::{Account, WalletJoin};
use id_core::log::{Binding, BindingCheck, Log};
use id_core::{KeyAlg, PrincipalId, Signer};
use id_eth::Address;
use serde::{Deserialize, Serialize};

use super::beside::{may_stand_beside, Joining, Side};
use super::email::JOINED_ROTATION;
use super::{key, EmailError, IdentityError, LinkError, Person};

/// How long the wallet's word to let a computer in counts, in seconds: as
/// long as a sign-in page waits.
const JOIN_WAIT: u64 = 600;

/// Keeps the key logs of wallet accounts, given out by the wallet's address.
/// A key log holds no secret. Each call may block.
pub trait WalletLogs: Send + Sync {
    /// The verified log of the account `wallet` owns; `None` when it has none.
    fn log(&self, wallet: &Address) -> Result<Option<Log>, WalletLogsError>;
    /// Keep `log`, which goes on from the one kept before, if any.
    fn keep(&self, log: &Log) -> Result<(), WalletLogsError>;
    /// The chain a wallet's word to let a computer in has to name.
    fn chain(&self) -> u64;
}

/// Why a log was not given out or kept.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum WalletLogsError {
    #[error("The sign-in service can't be reached. Try again in a moment.")]
    Unreachable,
    /// The wallet had an account and has no say in it now.
    #[error("This wallet no longer owns its account, so it can't sign you in.")]
    NotOwnerNow,
    /// Another computer added an entry meanwhile.
    #[error("Your account changed on another computer just now. Try again.")]
    MovedOn,
    #[error("The sign-in service didn't take this account's record ({0}).")]
    Refused(String),
}

/// What a wallet is to sign, and what its signature is for.
pub struct WalletAsk {
    wallet: Address,
    message: Vec<u8>,
    way: AskWay,
}

enum AskWay {
    /// Own this computer's ID.
    Own {
        /// It does already.
        ours: bool,
        /// The log the service keeps of it.
        held: Option<Log>,
    },
    /// Sign in to the account of this log, which has this computer in it,
    /// on this side.
    Inside(Log, Side),
    /// Let this computer into the account of this log, on this side.
    Join(Log, Box<WalletJoin>, Side),
}

impl WalletAsk {
    pub fn wallet(&self) -> &Address {
        &self.wallet
    }

    /// The text the wallet signs as a personal message.
    pub fn message(&self) -> String {
        String::from_utf8_lossy(&self.message).into_owned()
    }

    /// Whether the wallet has an account that is not this computer's ID.
    pub fn elsewhere(&self) -> bool {
        !matches!(self.way, AskWay::Own { .. })
    }
}

/// `identity/wallet-claim.json`.
#[derive(Serialize, Deserialize)]
struct Claim {
    version: u32,
    id: String,
    wallet: Address,
}

fn binding(wallet: &Address, proof: &[u8]) -> Binding {
    Binding {
        scheme: id_eth::SCHEME.to_string(),
        subject: wallet.to_vec(),
        proof: proof.to_vec(),
    }
}

impl Person {
    /// What `wallet` is to sign to sign in on this computer. Nothing is
    /// changed but for keys made ahead. Without `logs` it can only own this
    /// computer's own ID.
    pub fn wallet_ask(
        &self,
        logs: Option<&dyn WalletLogs>,
        wallet: &Address,
    ) -> Result<WalletAsk, LinkError> {
        self.get()?;
        let _kit = self.kit_lock();
        let own = self.own_wallet_log(wallet)?;
        let ours = id_eth::owner_address(own.state()) == Some(*wallet);
        let held = match logs.map(|logs| logs.log(wallet)) {
            None => None,
            Some(Ok(held)) => held,
            // Signing in again on this computer needs nobody.
            Some(Err(WalletLogsError::Unreachable)) if ours => None,
            Some(Err(e)) => return Err(LinkError::Logs(e)),
        };
        let ask = |id: &PrincipalId, way| WalletAsk {
            wallet: *wallet,
            message: id_eth::owner_message(id),
            way,
        };
        let held = match held {
            Some(held) if held.id() != own.id() => held,
            held => return Ok(ask(own.id(), AskWay::Own { ours, held })),
        };
        if id_eth::bound_address(own.state()).is_some() {
            // This computer's ID is that wallet's too: two accounts of one.
            return Err(EmailError::Apart.into());
        }
        let (side, device, rotation) = match self.in_use()? {
            false => {
                let label = self.label(JOINED_ROTATION);
                let device = self.device_key()?;
                (Side::Own, device, label)
            }
            true => {
                may_stand_beside(&own, &held, &Joining::Wallet)?;
                self.keep_or_leave_beside(&held)?;
                let (set, device) = self.beside_key("device-signing")?;
                (Side::Beside(set), device, String::new())
            }
        };
        if held.state().keys.contains_key(&device.public_key()) {
            // Let in before, and it was not kept here.
            return Ok(ask(&held.id().clone(), AskWay::Inside(held, side)));
        }
        let logs = logs.ok_or(WalletLogsError::Unreachable)?;
        let rotation = match side {
            Side::Own => key(&self.backend()?.keys, &rotation, KeyAlg::P256)?,
            Side::Beside(_) => self.beside_key("device-rotation")?.1,
        };
        let join = WalletJoin {
            account: *wallet,
            wallet: *wallet,
            identity: held.id().clone(),
            device_key: device.public_key(),
            rotation_key: rotation.public_key().fingerprint(),
            seq: held.state().seq + 1,
            deadline: self.now().max(held.state().at) + JOIN_WAIT,
            chain_id: logs.chain(),
        };
        Ok(WalletAsk {
            wallet: *wallet,
            message: join.message(),
            way: AskWay::Join(held, Box::new(join), side),
        })
    }

    /// A log kept beside from before stays only if it is of `held`'s account
    /// and the account has this computer's key in it: the wallet signs in
    /// to it again. Any other is set aside, and new keys are made.
    fn keep_or_leave_beside(&self, held: &Log) -> Result<(), IdentityError> {
        let side = self.account_side()?;
        if side == Side::Own {
            return Ok(());
        }
        let kept = self.read_side(side)?;
        let device = self.side_device(side).ok().map(|k| k.public_key());
        let again = kept.is_some_and(|k| k.id() == held.id())
            && device.is_some_and(|d| held.state().keys.contains_key(&d));
        if !again {
            self.leave_beside()?;
        }
        Ok(())
    }

    /// This computer's log, if `wallet` may sign in with it.
    pub(super) fn own_wallet_log(&self, wallet: &Address) -> Result<Log, LinkError> {
        self.finish_stopped()?;
        let own = self
            .read()?
            .ok_or_else(|| IdentityError::Unreadable("it is gone".into()))?;
        if self.email_claimed(&own)? {
            return Err(LinkError::Email);
        }
        let bound = id_eth::bound_address(own.state());
        match bound.or(self.wallet_claimed(&own)?) {
            Some(bound) if bound != *wallet => Err(LinkError::other(&bound)),
            _ => Ok(own),
        }
    }

    fn claim_file(&self) -> std::path::PathBuf {
        self.root.join("identity").join("wallet-claim.json")
    }

    /// The wallet the ID of `log` may belong to by now: the service was
    /// asked to keep a log that binds it, and its answer never came.
    pub(super) fn wallet_claimed(&self, log: &Log) -> Result<Option<Address>, IdentityError> {
        let text = match std::fs::read(self.claim_file()) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(IdentityError::Unreadable(e.to_string())),
        };
        // A damaged file says nothing.
        let claim = serde_json::from_slice::<Claim>(&text).ok();
        let claim = claim.filter(|c| c.version == 1 && c.id == log.id().as_str());
        Ok(claim.map(|c| c.wallet))
    }

    fn claim(&self, log: &Log, wallet: &Address) -> Result<(), IdentityError> {
        let claim = Claim {
            version: 1,
            id: log.id().as_str().to_string(),
            wallet: *wallet,
        };
        let text = serde_json::to_vec(&claim).expect("plain fields serialize");
        crate::files::write_whole(&self.claim_file(), &text)
            .map_err(|e| IdentityError::Save(e.to_string()))
    }

    /// The log says it now, or the service said no.
    fn unclaim_wallet(&self) {
        match std::fs::remove_file(self.claim_file()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => capsule_core::log::line(
                &format!("identity: a wallet's claim was not cleared ({e})"),
            ),
            _ => {}
        }
    }

    /// Sign in with the wallet's signature `proof` over what `ask` says.
    /// Gives the person's ID from here on. `go` is asked last, before
    /// anything is written here or left with `logs`.
    pub fn wallet_sign_in(
        &self,
        ask: WalletAsk,
        proof: &[u8],
        logs: Option<&dyn WalletLogs>,
        go: &dyn Fn() -> Result<(), String>,
    ) -> Result<PrincipalId, LinkError> {
        let WalletAsk { wallet, way, .. } = ask;
        let (held, join, side) = match way {
            AskWay::Own { ours, held } => {
                return self.own_sign_in(&wallet, proof, held, ours, logs, go);
            }
            AskWay::Inside(held, side) => (held, None, side),
            AskWay::Join(held, join, side) => (held, Some(join), side),
        };
        let device = self.side_device(side)?;
        let _kit = self.kit_lock();
        // Looked at again: the person took their time.
        let own = self.own_wallet_log(&wallet)?;
        if id_eth::bound_address(own.state()).is_some() || own.id() == held.id() {
            return Err(EmailError::Apart.into());
        }
        match side {
            Side::Own => self.unused()?,
            Side::Beside(_) => may_stand_beside(&own, &held, &Joining::Wallet)?,
        }
        let mut log = held;
        match join {
            None => {
                if !id_eth::EthBinding.owns(log.id(), &binding(&wallet, proof)) {
                    return Err(LinkError::Proof);
                }
                go().map_err(LinkError::Stopped)?;
            }
            Some(join) => {
                let logs = logs.ok_or(WalletLogsError::Unreachable)?;
                let refused = |e: iam_account::AccountError| LinkError::Refused(e.to_string());
                Account::local(log.id().clone())
                    .connect_wallet(log.state())
                    .and_then(|account| {
                        let (chain, now) = (logs.chain(), self.now());
                        account.join_by_wallet(&mut log, &join, proof, chain, now, &device)
                    })
                    .map_err(refused)?;
                go().map_err(LinkError::Stopped)?;
                // Kept there first. If that answer is lost, the next
                // sign-in finds this computer in the log.
                logs.keep(&log)?;
                // An app may have been approved while the service answered.
                if side == Side::Own {
                    self.unused()?;
                }
            }
        }
        match side {
            Side::Own => self.become_account(&own, &log, None)?,
            Side::Beside(_) => {
                let device = device.public_key();
                self.keep_beside(side, &own, &log, &Joining::Wallet, &device)?;
            }
        }
        Ok(log.id().clone())
    }

    /// Sign in with this computer's own ID. The service has the log before
    /// it is written here, so no other computer starts an account with the
    /// wallet meanwhile. `held` is what the service had of it.
    fn own_sign_in(
        &self,
        wallet: &Address,
        proof: &[u8],
        held: Option<Log>,
        ours: bool,
        logs: Option<&dyn WalletLogs>,
        go: &dyn Fn() -> Result<(), String>,
    ) -> Result<PrincipalId, LinkError> {
        if let Some(held) = held {
            let _kit = self.kit_lock();
            let own = self.own_wallet_log(wallet)?;
            let (here, there) = (own.entries(), held.entries());
            if there.len() > here.len() && there.starts_with(here) {
                // The service's answer was lost here, or other computers
                // joined, or one took this one out.
                let device = self.device_key()?;
                let inside = held.state().keys.contains_key(&device.public_key());
                if !inside || id_eth::owner_address(held.state()) != Some(*wallet) {
                    return Err(EmailError::Apart.into());
                }
                if !id_eth::EthBinding.owns(held.id(), &binding(wallet, proof)) {
                    return Err(LinkError::Proof);
                }
                go().map_err(LinkError::Stopped)?;
                self.write(&held)?;
                let _ = self.logs.accept(there);
                self.unclaim_wallet();
                return Ok(held.id().clone());
            }
            if !here.starts_with(there) {
                return Err(EmailError::Apart.into());
            }
        }
        let linked = self.link_wallet(wallet, proof, &|log| {
            go().map_err(LinkError::Stopped)?;
            let Some(logs) = logs else {
                return Ok(());
            };
            if !ours {
                // If the service's answer is lost, it may hold this log, and
                // nothing else may go on from the one here.
                self.claim(log, wallet)?;
            }
            match logs.keep(log) {
                Err(WalletLogsError::Unreachable) if ours => {
                    capsule_core::log::line(
                        "identity: a wallet signed in again with no sign-in service to leave its \
                         key log with",
                    );
                    Ok(())
                }
                Err(e) => {
                    if e != WalletLogsError::Unreachable {
                        self.unclaim_wallet();
                    }
                    Err(e.into())
                }
                Ok(()) => Ok(()),
            }
        })?;
        self.unclaim_wallet();
        Ok(linked)
    }

    /// The computers in the account, or the one of a local ID, oldest
    /// first: each key's fingerprint, when it was added, and whether it is
    /// this computer's. Asks the key store only when there are several.
    pub fn computers(&self) -> Result<Vec<(String, u64, bool)>, IdentityError> {
        self.get()?;
        let (side, log) = self.account_log()?;
        let found = iam_account::devices(&log);
        let this = match found.len() {
            1 => None,
            _ => Some(self.side_device(side)?.public_key()),
        };
        let shown = found.into_iter().map(|d| {
            let ours = this.as_ref().is_none_or(|this| *this == d.key);
            (d.key.fingerprint().to_hex(), d.added_at, ours)
        });
        Ok(shown.collect())
    }
}
