// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in to an Isonomic Account, and the account this computer keeps.
//!
//! **With a wallet.** The person signs in on a web page with a wallet of
//! their own. The engine gives the page's address ([`Accounts::begin`]) for
//! the window to open, takes the browser's return on a loopback page
//! ([`connections::loopback`]), checks the wallet's signature against this
//! computer's Isonomic ID, links the wallet in the ID's key log, keeps the
//! account, and only then tells the browser and the window.
//!
//! **With an email code**, without the page, is [`Emails`]: it asks the
//! sign-in service through the identity library's client. The calls the
//! window makes for both are in `wire`.
//!
//! **Signing out** ([`Accounts::sign_out`]) forgets the account here and no
//! more: the own ID, its log and its keys stay, so the same email or
//! wallet signs in again, and nothing asks for a kit.
//!
//! An account is a person's, not a workspace's: nothing here names or
//! counts workspaces, so an account can hold any number of them.
//!
//! **Second computers.** The page asks what the wallet is to sign
//! ([`Accounts::message`]) once it knows the wallet. A wallet that has an
//! account already lets this computer into it, where a service keeps the
//! key logs of wallet accounts ([`identity::WalletLogs`]).
//!
//! **With a phone wallet** by QR code, through WalletConnect, is `phone`;
//! **Isonomic's built-in wallet**, this computer's own ID, is `own`.
//!
//! **An account on a chain.** A test build can sign in with a wallet whose
//! account a chain on this computer holds, on another page (`chain`).

pub mod built_in;
#[cfg(feature = "test-sign-in")]
pub mod chain;
#[cfg(not(feature = "test-sign-in"))]
#[path = "no_chain.rs"]
mod chain;
mod email;
mod keeper;
mod own;
mod owner;
mod page;
pub mod phone;
mod record;
pub mod service;
#[cfg(feature = "test-sign-in")]
mod test_logs;
#[cfg(feature = "test-sign-in")]
mod test_page;
mod waiting;
mod wire;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use capsule_core::Clock;
use connections::loopback::{Loopback, SIGN_IN_WAIT, TURNED_DOWN};
use identity::{IdentityError, IdentityService, LinkError, WalletAsk, WalletLogs};
use tokio::sync::watch;
use tokio::task::AbortHandle;

pub use email::Emails;
pub use identity::WalletAddress;
pub use owner::Owner;
use page::Answer;
pub use page::{parse_address, show as show_address, Page, Way};
pub use phone::{PhoneError, PhonePairing, PhoneSetup, PhoneStatus, PhoneStep, Purpose};
use record::{NotKept, Record};
pub use waiting::Ended;
pub use wire::{computer_name, key_store, Wire, WireSigning};

/// The account the person is signed in to on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The account's address. Opaque: show it as given.
    pub address: String,
    /// The address of the wallet that signed the person in; none for an
    /// email code.
    pub wallet: Option<String>,
    pub way: Way,
    /// The email address, for [`Way::Email`].
    pub email: Option<String>,
    /// When the person signed in on this computer, in Unix seconds.
    pub signed_in: u64,
}

/// Where the current sign-in stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Progress {
    /// None, cancelled, or finished.
    #[default]
    Idle,
    /// The browser has not come back yet.
    Waiting,
    /// The browser came back; the wallet is being checked and linked.
    Finishing,
    /// The last one did not finish, and why, in words to show.
    Failed(String),
}

/// A sign-in under way: the page to open, and until when it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    /// Names this sign-in ([`Accounts::finished`]).
    pub session: String,
    /// A code the page shows too, so the person can see it is this one's.
    pub code: String,
    pub url: String,
    /// In Unix seconds.
    pub expires_at: u64,
}

/// Why a call was refused, in words to show.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AccountError {
    #[error("This version of Isonomic has no sign-in page set, so it can't sign you in yet.")]
    NoPage,
    #[error("You are already signed in on this computer.")]
    SignedIn,
    #[error(
        "This computer signed in with a wallet on a test chain. Start Isonomic with that chain \
         to sign in again."
    )]
    OnChain,
    #[error("A sign-in is just finishing. Try again in a moment.")]
    Finishing,
    /// The page for the browser's return could not be opened.
    #[error("{0}")]
    NotStarted(String),
    #[error(transparent)]
    Identity(#[from] IdentityError),
}

#[derive(Default)]
struct Current {
    /// Which sign-in is current: one replaced or cancelled changes nothing.
    number: u64,
    /// The current one's name, until its end was told.
    session: Option<String>,
    /// Someone waits for its end already.
    awaited: bool,
    /// Cancelled while it was finishing.
    stopped: bool,
    task: Option<AbortHandle>,
    /// Its page's secret, and what the wallet there was last asked to sign.
    state: String,
    ask: Option<WalletAsk>,
}

/// What the calls the window makes add to a sign-in on the page.
struct Window {
    /// Told once each is kept.
    signed_in: Box<dyn Fn() + Send + Sync>,
    /// False while "Only this device" is on.
    network: Box<dyn Fn() -> bool + Send + Sync>,
}

/// The person's account on this computer.
pub struct Accounts {
    root: PathBuf,
    page: Option<Page>,
    logs: Option<Arc<dyn WalletLogs>>,
    chain: chain::Side,
    identity: IdentityService,
    clock: Arc<dyn Clock>,
    current: Mutex<Current>,
    progress: watch::Sender<Progress>,
    window: OnceLock<Window>,
    /// Signing in with a phone wallet by QR code.
    phone: phone::Phones,
}

impl Accounts {
    /// The account kept in the Capsule at `root`, the one `identity` is of.
    /// With no `page` it can be read and nobody can sign in.
    pub fn open(
        root: &Path,
        page: Option<Page>,
        identity: IdentityService,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        Self::open_with(root, page, None, identity, clock)
    }

    /// The same, with the key logs of wallet accounts, so that a wallet
    /// that has an account brings this computer into it.
    pub fn open_with(
        root: &Path,
        page: Option<Page>,
        logs: Option<Arc<dyn WalletLogs>>,
        identity: IdentityService,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        Self::build(root, (page, logs), chain::Side::off(), identity, clock)
    }

    /// The same, signing in with a wallet whose account is on the chain that
    /// `open` opens.
    #[cfg(feature = "test-sign-in")]
    pub fn open_on_chain(
        root: &Path,
        open: chain::Open,
        identity: IdentityService,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        let chain = chain::Side::on(open);
        Self::build(root, (None, None), chain, identity, clock)
    }

    fn build(
        root: &Path,
        (page, logs): (Option<Page>, Option<Arc<dyn WalletLogs>>),
        chain: chain::Side,
        identity: IdentityService,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        let accounts = Arc::new(Self {
            root: root.to_path_buf(),
            page,
            logs,
            chain,
            identity,
            clock,
            current: Mutex::default(),
            progress: watch::Sender::default(),
            window: OnceLock::new(),
            phone: phone::Phones::default(),
        });
        accounts.leave_unrecorded();
        accounts
    }

    /// The account the person is signed in to, if any. Reads the Capsule,
    /// never the key store or the network.
    pub fn account(&self) -> Result<Option<Account>, IdentityError> {
        let kept = record::read(&self.root).unwrap_or_else(|e| {
            capsule_core::log::line(&format!(
                "account: identity/account.json can't be used ({e}); the person can sign in again"
            ));
            None
        });
        let Some(kept) = kept else {
            return Ok(None);
        };
        // The key log is what says how this ID is linked.
        let linked = match &kept.wallet {
            Some(kept_wallet) if kept.on_chain => {
                chain::signed_in(&self.root).is_some_and(|w| page::show(&w) == *kept_wallet)
            }
            Some(kept_wallet) => self
                .identity
                .wallet()?
                .is_some_and(|(id, wallet)| id == kept.id && page::show(&wallet) == *kept_wallet),
            // The built-in wallet with the kit alone is the ID itself.
            None if kept.way == Way::IsonomicWallet && kept.email.is_none() => {
                self.identity.person_id()? == kept.id
            }
            None => self.identity.email_login()?.is_some_and(|id| id == kept.id),
        };
        // A wallet account's address is the one added here, if any.
        let email = match (kept.email, &kept.wallet) {
            (None, Some(_)) => record::added_email(&self.root, &kept.id),
            (email, _) => email,
        };
        Ok(linked.then_some(Account {
            address: kept.address,
            wallet: kept.wallet,
            way: kept.way,
            email,
            signed_in: kept.signed_in,
        }))
    }

    /// Follow the sign-in. Marked changed once more when it ends: read
    /// [`Accounts::account`] then.
    pub fn progress(&self) -> watch::Receiver<Progress> {
        self.progress.subscribe()
    }

    /// Start a sign-in and give the page to open in the person's browser.
    /// One still waiting for the browser is replaced: the person closed its
    /// page, or lost it.
    pub async fn begin(self: &Arc<Self>) -> Result<Started, AccountError> {
        if self.chain.is_on() {
            return self.begin_on_chain().await;
        }
        let page = self.page.clone().ok_or(AccountError::NoPage)?;
        if chain::claimed(&self.root).map_err(AccountError::NotStarted)? {
            return Err(AccountError::OnChain);
        }
        let this = Arc::clone(self);
        // The key store may block on the system; keep it off the runtime.
        let id = blocking(move || {
            if this.account()?.is_some() {
                return Err(AccountError::SignedIn);
            }
            Ok(this.identity.person_id()?)
        })
        .await
        .unwrap_or_else(|| Err(AccountError::NotStarted(STOPPED.into())))?;
        let back = Loopback::bind(0).await.map_err(AccountError::NotStarted)?;
        let state = connections::oauth::random(32).map_err(AccountError::NotStarted)?;
        let session = connections::oauth::random(16).map_err(AccountError::NotStarted)?;
        let code = waiting::code().map_err(AccountError::NotStarted)?;
        let started = Started {
            url: page.address(&id, &back.redirect(), &state, &code),
            session,
            code,
            expires_at: self.now() + SIGN_IN_WAIT.as_secs(),
        };

        let mut current = self.lock();
        let number = self.replace(&mut current, &started.session)?;
        current.state = state.clone();
        let task = tokio::spawn(wait(Arc::downgrade(self), number, back, state));
        current.task = Some(task.abort_handle());
        self.progress.send_replace(Progress::Waiting);
        Ok(started)
    }

    /// Make `session` the current sign-in, in place of one still waiting,
    /// and give its number.
    fn replace(&self, current: &mut Current, session: &str) -> Result<u64, AccountError> {
        if *self.progress.borrow() == Progress::Finishing {
            return Err(AccountError::Finishing);
        }
        if let Some(task) = current.task.take() {
            task.abort();
        }
        current.number += 1;
        current.session = Some(session.to_string());
        current.awaited = false;
        current.stopped = false;
        current.state = String::new();
        current.ask = None;
        self.progress.send_replace(Progress::Idle);
        Ok(current.number)
    }

    /// Stop the sign-in under way. True if there was one. One already
    /// finishing stops unless its wallet is linked by then.
    pub fn cancel(&self) -> bool {
        self.stop(&mut self.lock())
    }

    fn stop(&self, current: &mut Current) -> bool {
        let now = self.progress.borrow().clone();
        match now {
            Progress::Waiting => {}
            Progress::Finishing => {
                current.stopped = true;
                return true;
            }
            _ => return false,
        }
        if let Some(task) = current.task.take() {
            task.abort();
        }
        current.number += 1;
        self.progress.send_replace(Progress::Idle);
        true
    }

    /// Move sign-in `number` on, if it is still the current one.
    fn advance(&self, number: u64, to: Progress) -> bool {
        let current = self.lock();
        let ours = current.number == number;
        if ours {
            self.progress.send_replace(to);
        }
        ours
    }

    /// Whether a sign-in that is finishing may still be kept.
    fn may_keep(&self) -> Result<(), String> {
        if self.lock().stopped {
            return Err(TURNED_DOWN.to_string());
        }
        self.may_ask()
    }

    /// Whether the service may be asked: not while "Only this device" is on.
    fn may_ask(&self) -> Result<(), String> {
        match self.window.get() {
            Some(window) if !(window.network)() => Err(waiting::REMOTE_OFF.to_string()),
            _ => Ok(()),
        }
    }

    /// What `wallet`, connected on the page that knows `state`, is to sign.
    /// The error is in words to show. Blocks.
    pub fn message(&self, state: &str, wallet: &WalletAddress) -> Result<String, String> {
        const ENDED: &str = "This sign-in has ended. Go back to Isonomic and start again.";
        let current = |current: &Current| {
            let waits = *self.progress.borrow() == Progress::Waiting;
            (waits && current.state == state).then_some(current.number)
        };
        let number = current(&self.lock()).ok_or(ENDED)?;
        self.may_ask()?;
        let ask = self.identity.wallet_ask(self.logs.as_deref(), wallet);
        let ask = ask.map_err(|e| e.to_string())?;
        let message = ask.message();
        let mut now = self.lock();
        if current(&now) != Some(number) {
            return Err(ENDED.to_string());
        }
        now.ask = Some(ask);
        Ok(message)
    }

    /// Check the page's answer, link the wallet and keep the account.
    fn finish(&self, text: &str) -> Result<(), String> {
        let answer = Answer::read(text)
            .ok_or("The sign-in page's answer can't be read. Update Isonomic, then try again.")?;
        // Two sign-ins at once: the first to finish stands.
        if self.account().map_err(|e| e.to_string())?.is_some() {
            return Err(AccountError::SignedIn.to_string());
        }
        let words = |e: LinkError| e.to_string();
        let logs = self.logs.as_deref();
        let asked = self.lock().ask.take();
        let ask = match asked.filter(|ask| *ask.wallet() == answer.wallet) {
            Some(ask) => ask,
            // A page that did not ask had the owner message signed.
            None => {
                self.may_ask()?;
                self.identity
                    .wallet_ask(logs, &answer.wallet)
                    .map_err(words)?
            }
        };
        self.sign_in_with(ask, &answer.proof, &|| self.may_keep())
    }

    /// Sign in with the wallet's signature `proof` over what `ask` says,
    /// and keep the account. `go` is asked last, before anything is written.
    fn sign_in_with(
        &self,
        ask: WalletAsk,
        proof: &[u8],
        go: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        let wallet = page::show(ask.wallet());
        let id = self
            .identity
            .wallet_sign_in(ask, proof, self.logs.as_deref(), go)
            .map_err(|e| e.to_string())?;
        let kept = Record {
            version: record::VERSION,
            id,
            address: wallet.clone(),
            wallet: Some(wallet),
            way: Way::Wallet,
            email: None,
            on_chain: false,
            signed_in: self.now(),
        };
        self.keep(&kept)
    }

    fn keep(&self, kept: &Record) -> Result<(), String> {
        // An own ID's wallet stays linked if this fails; signing in again
        // finds it linked and only keeps the account.
        self.keep_record(kept).map_err(|e| match e {
            NotKept::Unsaved(e) => {
                format!("Isonomic couldn't save your account in its data folder ({e}). Try again.")
            }
            NotKept::Unread(None) => STOPPED.to_string(),
            NotKept::Unread(Some(e)) => e,
        })
    }

    /// Tell how sign-in `number` ended: the window first.
    fn end(&self, number: u64, done: Result<(), String>) {
        if let Some(window) = self.window.get().filter(|_| done.is_ok()) {
            (window.signed_in)();
        }
        let to = done.map_or_else(Progress::Failed, |()| Progress::Idle);
        self.advance(number, to);
    }

    /// The computers in the account, or the one of a local ID: each key's
    /// fingerprint, since when, and whether it is this computer's.
    fn computers(&self) -> Result<Vec<(String, u64, bool)>, IdentityError> {
        match self.chain_computers() {
            Some(computers) => Ok(computers),
            None => self.identity.computers(),
        }
    }

    /// Where this computer holds its keys, as far as the key store has said.
    pub fn key_place(&self) -> Option<identity::KeyPlace> {
        self.identity.key_place()
    }

    /// Forget on this computer that the person is signed in: an account
    /// joined beside the own ID whole (`identity`'s `beside`), else the
    /// record alone, so only the same email or wallet signs in again.
    pub fn sign_out(&self) -> Result<(), String> {
        self.identity.leave_beside().map_err(|e| e.to_string())?;
        record::forget(&self.root)
    }

    fn now(&self) -> u64 {
        self.clock.now_unix().max(0) as u64
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Drop for Accounts {
    fn drop(&mut self) {
        if let Some(task) = self.lock().task.take() {
            task.abort();
        }
    }
}

/// What a person reads when the work itself broke off.
const STOPPED: &str = "Isonomic stopped before the sign-in finished. Try again.";

/// Run `work` off the runtime; `None` if it broke off.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

/// Wait for the browser's return and finish sign-in `number`. It holds the
/// service only once the browser is back, so a dropped service ends it.
async fn wait(accounts: Weak<Accounts>, number: u64, back: Loopback, state: String) {
    let returned = back.returned(&state).await;
    let Some(accounts) = accounts.upgrade() else {
        return;
    };
    let returned = match returned {
        Ok(returned) => returned,
        Err(why) => {
            accounts.advance(number, Progress::Failed(why));
            return;
        }
    };
    if !accounts.advance(number, Progress::Finishing) {
        returned.answer(false).await;
        return;
    }
    let (this, text) = (Arc::clone(&accounts), returned.code.clone());
    let done = blocking(move || this.finish(&text))
        .await
        .unwrap_or_else(|| Err(STOPPED.to_string()));
    let signed_in = done.is_ok();
    // Kept first, then told: the window, then the browser.
    accounts.end(number, done);
    returned.answer(signed_in).await;
}
