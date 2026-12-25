// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a phone wallet by QR code, through WalletConnect
//! (`walletconnect`), with no browser.
//!
//! [`Accounts::phone_begin`] makes a pairing and proposes a session; the
//! window draws its `wc:` address. Once the wallet connects, it is asked to
//! sign exactly what the page has a wallet sign ([`identity::WalletAsk`]):
//! the owner message for a new account, or the identity library's join
//! message for a computer joining one. The signature is checked offline
//! here, as the page's is, and the computer signs in the same way. Then
//! the session is deleted: nothing stays connected.
//!
//! [`Accounts::phone_status`] gives each state in turn and waits for the
//! next, as `sign_in_finish` waits. Only `personal_sign` (version 1) is
//! asked; a contract wallet, whose signature can't be checked offline, is
//! refused.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use connections::loopback::TURNED_DOWN;
use identity::WalletAsk;
use tokio::sync::watch;
use walletconnect::{Error as WcError, Metadata, Pairing, Proposal, Session};

use crate::{blocking, page, waiting, Account, Accounts};

/// The variable that holds the WalletConnect project ID.
pub const ENV_PROJECT_ID: &str = "ISONOMIC_WALLETCONNECT_PROJECT_ID";
/// The variable that names another relay than WalletConnect's.
pub const ENV_RELAY: &str = "ISONOMIC_WALLETCONNECT_RELAY";

/// How long the relay has to take the proposal.
pub const CONNECT_WAIT: Duration = Duration::from_secs(20);

/// How long the wallet has to sign once it is connected.
pub const SIGN_WAIT: Duration = Duration::from_secs(300);

/// How long the relay has to take the session's end, once the sign-in has
/// ended and been told.
pub const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// What the person reads when a contract wallet signs.
pub const CONTRACT_WALLET: &str = "This looks like a smart contract wallet (such as Safe or a smart \
     wallet). Isonomic can't check its signature on this computer, so it isn't supported yet. Use a \
     wallet with its own key.";
/// And when the signature is not the connected wallet's own key's.
pub const WRONG_SIGNER: &str =
    "The signature isn't from the wallet that connected. If it is a smart \
     contract wallet, those aren't supported yet. Use a wallet with its own key.";

/// Waits the given time: a timer in the engine, by hand in tests.
pub type Wait = Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// What a phone wallet connects through.
pub struct PhoneSetup {
    pub relay: String,
    /// None: the feature answers that it is not set up.
    pub project_id: Option<String>,
    pub metadata: Metadata,
    /// This computer's name, for the window to show beside the code.
    pub computer_name: String,
    pub wait: Wait,
}

impl PhoneSetup {
    /// From the values of [`ENV_PROJECT_ID`] and [`ENV_RELAY`], waiting on
    /// Tokio's timer.
    pub fn from_env(project_id: Option<&str>, relay: Option<&str>, computer_name: &str) -> Self {
        let set = |v: Option<&str>| v.map(str::trim).filter(|v| !v.is_empty()).map(String::from);
        Self {
            relay: set(relay).unwrap_or_else(|| walletconnect::DEFAULT_RELAY.to_string()),
            project_id: set(project_id),
            metadata: Metadata {
                name: "Isonomic Desktop".into(),
                description: "Sign in to your Isonomic Account on this computer".into(),
                url: "https://isonomic.com".into(),
                icons: vec![],
            },
            computer_name: computer_name.to_string(),
            wait: Arc::new(|d| Box::pin(tokio::time::sleep(d))),
        }
    }
}

/// What the person is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A new account at the wallet's address.
    SignUp,
    /// This computer joins the account the wallet has.
    Join,
    /// A wallet added to the account this computer is in.
    Link,
}

/// A pairing for the window to show.
#[derive(Clone, PartialEq, Eq)]
pub struct PhonePairing {
    pub session: String,
    /// The `wc:` address to draw as a QR code. It holds the pairing's key:
    /// show it, never log it.
    pub uri: String,
    /// In Unix seconds.
    pub expires_at: u64,
    pub computer_name: String,
    /// This computer's key's fingerprint, as `account.devices` gives it.
    pub fingerprint: String,
}

impl std::fmt::Debug for PhonePairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The address holds the pairing's key.
        f.debug_struct("PhonePairing")
            .field("session", &self.session)
            .field("expires_at", &self.expires_at)
            .field("computer_name", &self.computer_name)
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

/// Where a phone wallet's sign-in stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneStatus {
    Waiting,
    Connected {
        wallet: String,
        wallet_name: String,
    },
    /// The wallet was asked to sign.
    Signing,
    Done {
        account: Account,
    },
    Declined,
    Expired,
    Refused {
        why: String,
    },
}

impl PhoneStatus {
    fn ended(&self) -> bool {
        !matches!(self, Self::Waiting | Self::Connected { .. } | Self::Signing)
    }
}

/// Why a phone sign-in did not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PhoneError {
    #[error("Connecting a phone wallet isn't set up in this version of Isonomic.")]
    NotSetUp,
    #[error("{}", waiting::REMOTE_OFF)]
    RemoteOff,
    #[error("You are already signed in on this computer.")]
    SignedIn,
    #[error("{0}")]
    NotSupported(String),
    #[error("{0}")]
    Failed(String),
}

struct Run {
    session: String,
    states: Vec<PhoneStatus>,
    told: usize,
    /// Set to end the run's task; dropped, it ends it too. The task, not
    /// an abort, ends it, so a connected wallet is told the session ended.
    stop: watch::Sender<bool>,
    /// Cancelled: nothing is kept from here on.
    cancelled: bool,
    /// The signature is being checked and kept: it finishes on its own.
    finishing: bool,
}

/// The phone sign-in of an [`Accounts`].
#[derive(Default)]
pub(crate) struct Phones {
    setup: std::sync::OnceLock<PhoneSetup>,
    run: Mutex<Option<Run>>,
    changed: watch::Sender<u64>,
}

impl Phones {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Run>> {
        self.run.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Add `state` to the run `session` names, if it is still current.
    fn push(&self, session: &str, state: PhoneStatus) -> bool {
        let mut run = self.lock();
        let Some(run) = run.as_mut().filter(|r| r.session == session) else {
            return false;
        };
        if run.states.last().is_some_and(PhoneStatus::ended) {
            return false;
        }
        run.states.push(state);
        self.changed.send_modify(|n| *n += 1);
        true
    }

    fn cancelled(&self, session: &str) -> bool {
        let run = self.lock();
        run.as_ref()
            .is_none_or(|r| r.session != session || r.cancelled)
    }
}

fn failed(e: WcError) -> PhoneError {
    match e {
        WcError::NotSetUp(_) => PhoneError::NotSetUp,
        WcError::Unreachable(_) => PhoneError::Failed(
            "The WalletConnect relay can't be reached. Check your connection, then try again."
                .into(),
        ),
        other => PhoneError::Failed(format!(
            "Isonomic couldn't start connecting a wallet ({other})."
        )),
    }
}

/// How a step that broke off ends the sign-in.
fn ended(e: WcError) -> PhoneStatus {
    match e {
        WcError::Declined => PhoneStatus::Declined,
        WcError::Unsupported(why) => PhoneStatus::Refused {
            why: format!("Your wallet can't sign this ({why})."),
        },
        WcError::Unreachable(_) => PhoneStatus::Refused {
            why: "The connection to the WalletConnect relay was lost. Try again.".into(),
        },
        other => PhoneStatus::Refused {
            why: format!("The wallet's answer can't be used ({other})."),
        },
    }
}

impl Accounts {
    /// Say how a phone wallet connects. Set once; without it, or without a
    /// project ID, [`Accounts::phone_begin`] answers that it is not set up.
    pub fn serve_phone(&self, setup: PhoneSetup) {
        let _ = self.phone.setup.set(setup);
    }

    /// Start a sign-in with a phone wallet, in place of one under way.
    pub async fn phone_begin(
        self: &Arc<Self>,
        purpose: Purpose,
    ) -> Result<PhonePairing, PhoneError> {
        let setup = self.phone.setup.get().ok_or(PhoneError::NotSetUp)?;
        let project = setup.project_id.clone().ok_or(PhoneError::NotSetUp)?;
        self.may_ask().map_err(|_| PhoneError::RemoteOff)?;
        if purpose == Purpose::Link {
            let why =
                "Adding a phone wallet to an account you are signed in to isn't supported yet.";
            return Err(PhoneError::NotSupported(why.into()));
        }
        let on_chain = crate::chain::claimed(&self.root).map_err(PhoneError::Failed)?;
        if self.chain.is_on() || on_chain {
            return Err(PhoneError::NotSupported(
                crate::AccountError::OnChain.to_string(),
            ));
        }
        let this = Arc::clone(self);
        let fingerprint = blocking(move || {
            if this
                .account()
                .map_err(|e| PhoneError::Failed(e.to_string()))?
                .is_some()
            {
                return Err(PhoneError::SignedIn);
            }
            let computers = this
                .identity
                .computers()
                .map_err(|e| PhoneError::Failed(e.to_string()))?;
            Ok(computers
                .into_iter()
                .find(|c| c.2)
                .map(|c| c.0)
                .unwrap_or_default())
        })
        .await
        .unwrap_or_else(|| Err(PhoneError::Failed(crate::STOPPED.into())))?;
        let now = self.now();
        let pairing = Pairing::new(now).map_err(failed)?;
        let proposal = Proposal::send(&setup.relay, &project, &pairing, &setup.metadata, now);
        let proposal = tokio::select! {
            proposal = proposal => proposal.map_err(failed)?,
            () = (setup.wait)(CONNECT_WAIT) => return Err(failed(WcError::Unreachable("no answer".into()))),
        };
        let session = connections::oauth::random(16).map_err(PhoneError::Failed)?;

        let (stop, stopped) = watch::channel(false);
        let mut run = self.phone.lock();
        if let Some(old) = run.take() {
            old.stop.send_replace(true);
        }
        tokio::spawn(go(
            Arc::downgrade(self),
            session.clone(),
            purpose,
            proposal,
            pairing.expires_at,
            stopped,
        ));
        *run = Some(Run {
            session: session.clone(),
            states: vec![PhoneStatus::Waiting],
            told: 0,
            stop,
            cancelled: false,
            finishing: false,
        });
        self.phone.changed.send_modify(|n| *n += 1);
        Ok(PhonePairing {
            session,
            uri: pairing.uri(),
            expires_at: pairing.expires_at,
            computer_name: setup.computer_name.clone(),
            fingerprint,
        })
    }

    /// The next state of the phone sign-in `session` names, waiting for it
    /// if it was told already. One that ended stays ended; one unknown is
    /// [`PhoneStatus::Expired`].
    pub async fn phone_status(&self, session: &str) -> PhoneStatus {
        let mut changes = self.phone.changed.subscribe();
        loop {
            {
                let mut run = self.phone.lock();
                let Some(run) = run.as_mut().filter(|r| r.session == session) else {
                    return PhoneStatus::Expired;
                };
                if let Some(state) = run.states.get(run.told).cloned() {
                    if !state.ended() {
                        run.told += 1;
                    }
                    return state;
                }
            }
            // The sender is `self`'s: it does not end first.
            let _ = changes.changed().await;
        }
    }

    /// Stop the phone sign-in `session` names. One whose signature is being
    /// kept finishes unless it is not kept by then.
    pub fn phone_cancel(&self, session: &str) {
        let mut run = self.phone.lock();
        let Some(current) = run.as_mut().filter(|r| r.session == session) else {
            return;
        };
        current.cancelled = true;
        if current.finishing || current.states.last().is_some_and(PhoneStatus::ended) {
            return;
        }
        current.stop.send_replace(true);
        current.states.push(PhoneStatus::Declined);
        self.phone.changed.send_modify(|n| *n += 1);
    }
}

/// Once the run is told to stop, or is gone.
async fn told_to_stop(mut stop: watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// The sign-in `session` names, from the proposal to its end.
async fn go(
    accounts: Weak<Accounts>,
    session: String,
    purpose: Purpose,
    proposal: Proposal,
    expires_at: u64,
    stop: watch::Receiver<bool>,
) {
    let Some(wait) = accounts
        .upgrade()
        .and_then(|a| a.phone.setup.get().map(|s| Arc::clone(&s.wait)))
    else {
        return;
    };
    let left = expires_at.saturating_sub(accounts.upgrade().map_or(0, |a| a.now()));
    let settled = tokio::select! {
        settled = proposal.settled() => settled,
        () = wait(Duration::from_secs(left)) => {
            if let Some(accounts) = accounts.upgrade() {
                accounts.phone.push(&session, PhoneStatus::Expired);
            }
            return;
        }
        // Cancelled or replaced: no session was made, nothing to end.
        () = told_to_stop(stop.clone()) => return,
    };
    let Some(accounts) = accounts.upgrade() else {
        return;
    };
    let (end, wallet) = match settled {
        Ok(mut wallet) => {
            let end = signed(&accounts, &session, purpose, &mut wallet, &wait, stop).await;
            (end, Some(wallet))
        }
        Err(e) => (ended(e), None),
    };
    let end = match end {
        PhoneStatus::Refused { why } if why == TURNED_DOWN => PhoneStatus::Declined,
        end => end,
    };
    if let PhoneStatus::Done { .. } = end {
        if let Some(window) = accounts.window.get() {
            (window.signed_in)();
        }
    }
    // Told first: a relay slow to take the session's end holds up nothing.
    accounts.phone.push(&session, end);
    drop(accounts);
    if let Some(wallet) = wallet {
        tokio::select! {
            () = wallet.delete() => {}
            () = wait(CLOSE_WAIT) => {}
        }
    }
}

/// Ask the connected `wallet` to sign, check the signature and sign in.
async fn signed(
    accounts: &Arc<Accounts>,
    session: &str,
    purpose: Purpose,
    wallet: &mut Session,
    wait: &Wait,
    stop: watch::Receiver<bool>,
) -> PhoneStatus {
    let refused = |why: &str| PhoneStatus::Refused {
        why: why.to_string(),
    };
    let connected = PhoneStatus::Connected {
        wallet: wallet.account.clone(),
        wallet_name: wallet.wallet_name.clone(),
    };
    if !accounts.phone.push(session, connected) {
        return PhoneStatus::Declined;
    }
    let Some(address) = page::hex(&wallet.account).and_then(|a| <[u8; 20]>::try_from(a).ok())
    else {
        return refused("The wallet's address can't be read.");
    };
    if let Err(why) = accounts.may_ask() {
        return refused(&why);
    }
    let this = Arc::clone(accounts);
    let ask = blocking(move || asked(&this, &address, purpose)).await;
    let ask = match ask.unwrap_or_else(|| Err(crate::STOPPED.into())) {
        Ok(ask) => ask,
        Err(why) => return refused(&why),
    };
    let message = ask.message();
    accounts.phone.push(session, PhoneStatus::Signing);
    let proof = tokio::select! {
        proof = wallet.personal_sign(message.as_bytes(), accounts.now()) => proof,
        () = wait(SIGN_WAIT) => return PhoneStatus::Expired,
        // Cancelled or replaced: told already; the session still ends.
        () = told_to_stop(stop) => return PhoneStatus::Declined,
    };
    let proof = match proof {
        Ok(proof) => proof,
        Err(e) => return ended(e),
    };
    if proof.len() != 65 {
        return refused(CONTRACT_WALLET);
    }
    if id_eth::recover(message.as_bytes(), &proof) != Some(address) {
        return refused(WRONG_SIGNER);
    }
    if let Some(run) = accounts
        .phone
        .lock()
        .as_mut()
        .filter(|r| r.session == session)
    {
        run.finishing = true;
    }
    let (this, session) = (Arc::clone(accounts), session.to_string());
    let kept = blocking(move || {
        let go = || match this.phone.cancelled(&session) {
            true => Err(TURNED_DOWN.to_string()),
            false => this.may_ask(),
        };
        this.sign_in_with(ask, &proof, &go)?;
        this.account()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| crate::STOPPED.to_string())
    })
    .await;
    match kept.unwrap_or_else(|| Err(crate::STOPPED.into())) {
        Ok(account) => PhoneStatus::Done { account },
        Err(why) => refused(&why),
    }
}

/// What `wallet` is to sign for `purpose`. Blocks.
fn asked(accounts: &Accounts, wallet: &[u8; 20], purpose: Purpose) -> Result<WalletAsk, String> {
    // Two sign-ins at once: the first to finish stands.
    if accounts.account().map_err(|e| e.to_string())?.is_some() {
        return Err(crate::AccountError::SignedIn.to_string());
    }
    let ask = accounts
        .identity
        .wallet_ask(accounts.logs.as_deref(), wallet);
    let ask = ask.map_err(|e| e.to_string())?;
    let ours = accounts.identity.wallet().map_err(|e| e.to_string())?;
    let again = ours.is_some_and(|(_, bound)| bound == *wallet);
    if purpose == Purpose::Join && !ask.elsewhere() && !again {
        return Err(
            "This wallet has no Isonomic Account yet. Choose to make one with it instead.".into(),
        );
    }
    Ok(ask)
}
