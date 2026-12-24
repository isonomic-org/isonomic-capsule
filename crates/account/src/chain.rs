// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a wallet whose account is on a chain. Test builds only,
//! and only a chain that runs on this computer.
//!
//! The account is at the wallet's own address, and a contract there holds
//! its computers. The identity library serves the page and brings the
//! wallet's signature to the chain (`wallet_login_test::SignIn`). The engine
//! makes this computer's keys, says which wallets may sign in here, and keeps
//! the account once the chain has this computer in it.
//!
//! The wallet is written down before its signature is sent. If the chain's
//! answer is lost, connecting the same wallet again finds out, and until then
//! neither another wallet nor an email signs in here.

mod kept;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use connections::loopback::{SIGN_IN_WAIT, TOO_LONG, TURNED_DOWN};
use id_core::PublicKey;
use id_eth::admission::{Admission, Contract};
use id_eth::wallet::WalletAccount;
use id_eth::Address;
use wallet_login_test::{Chain, ChainError, Outcome, SignIn};

use crate::record::{self, Record};
use crate::{page, waiting, AccountError, Accounts, Progress, Started, Way, STOPPED};

/// Opens the way to the chain, once for each use.
pub type Open = Arc<dyn Fn() -> Result<Box<dyn Chain>, ChainError> + Send + Sync>;

/// How often to look whether a sign-in is over.
const LOOK: Duration = Duration::from_millis(100);

const NOT_KNOWN: &str = "Your wallet signed, and the test chain has not answered. This computer \
                         may be in your account already. Sign in with the same wallet again to \
                         find out.";

/// The chain, if this engine has one, and the turn to change what is kept.
pub(crate) struct Side {
    open: Option<Open>,
    turn: Mutex<()>,
}

impl Side {
    pub(crate) fn off() -> Self {
        Self {
            open: None,
            turn: Mutex::default(),
        }
    }

    pub(crate) fn on(open: Open) -> Self {
        Self {
            open: Some(open),
            ..Self::off()
        }
    }

    pub(crate) fn is_on(&self) -> bool {
        self.open.is_some()
    }

    /// Held while a sign-in is checked and written down, by wallet or by
    /// email, so that only one of them has this computer.
    pub(crate) fn turn(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The wallet that signed in to the Capsule at `root`, if its account has
/// this computer. Reads one file.
pub(crate) fn signed_in(root: &Path) -> Option<Address> {
    let kept = kept::read(root).unwrap_or_else(|why| {
        capsule_core::log::line(&format!("account: {why}"));
        None
    });
    kept.filter(kept::Kept::is_in).and_then(|kept| kept.wallet)
}

/// Whether a wallet has this computer on the chain, or may have.
pub(crate) fn claimed(root: &Path) -> Result<bool, String> {
    Ok(kept::read(root)?.is_some_and(|kept| kept.wallet.is_some()))
}

/// The chain as one sign-in may use it: the engine's own rules come first.
struct Watched {
    accounts: Weak<Accounts>,
    number: u64,
    device: PublicKey,
    chain: Box<dyn Chain>,
}

/// Something to show on the page.
fn no(why: impl ToString) -> ChainError {
    ChainError::Failed(why.to_string())
}

impl Watched {
    fn accounts(&self) -> Result<Arc<Accounts>, ChainError> {
        self.accounts.upgrade().ok_or_else(|| no(STOPPED))
    }
}

impl Chain for Watched {
    fn contract(&self) -> Contract {
        self.chain.contract()
    }

    fn node(&self) -> String {
        self.chain.node()
    }

    fn account(&self, wallet: &Address) -> Result<WalletAccount, ChainError> {
        let accounts = self.accounts()?;
        accounts.may_ask().map_err(no)?;
        accounts.takes(wallet).map_err(no)?;
        let account = self.chain.account(wallet)?;
        if account.genesis().is_some() && account.computer(&self.device).is_none() {
            accounts.identity.may_join().map_err(no)?;
        }
        Ok(account)
    }

    fn admit(&self, admission: &Admission, signature: &[u8]) -> Result<WalletAccount, ChainError> {
        let accounts = self.accounts()?;
        accounts.may_keep().map_err(no)?;
        // Looked at again: the person took their time.
        if admission.sequence > 0 {
            accounts.identity.may_join().map_err(no)?;
        }
        // Finishing already if the answer to an earlier signature was lost.
        let before = accounts.progress.borrow().clone();
        if !accounts.advance(self.number, Progress::Finishing) {
            return Err(no(TURNED_DOWN));
        }
        let sent = accounts.claim(&admission.wallet).map_err(no);
        let sent = sent.and_then(|new| {
            let answer = self.chain.admit(admission, signature);
            if new && matches!(&answer, Err(e) if !matches!(e, ChainError::NotKnown(_))) {
                accounts.unclaim();
            }
            answer
        });
        // The person can try again on the page. If the chain may have the
        // signature, a cancel from now on still waits for how it ended.
        let lost = matches!(sent, Err(ChainError::NotKnown(_)));
        if sent.is_err() && !lost && !accounts.lock().stopped {
            accounts.advance(self.number, before);
        }
        sent
    }
}

impl Accounts {
    /// Whether `wallet` may sign in on this computer, in words if not.
    fn takes(&self, wallet: &Address) -> Result<(), String> {
        if self.account().map_err(|e| e.to_string())?.is_some() {
            return Err(AccountError::SignedIn.to_string());
        }
        match kept::read(&self.root)?.and_then(|kept| kept.wallet) {
            Some(other) if other != *wallet => Err(format!(
                "This computer signs in with another wallet ({}). Connect that one.",
                page::show(&other)
            )),
            _ => self
                .identity
                .takes_wallet(wallet)
                .map_err(|e| e.to_string()),
        }
    }

    /// Write down that the chain may have this computer in the account of
    /// `wallet`. True if it was not written yet.
    fn claim(&self, wallet: &Address) -> Result<bool, String> {
        let _turn = self.chain.turn();
        self.takes(wallet)?;
        let mut kept = kept::read(&self.root)?.ok_or(STOPPED)?;
        let new = kept.wallet.is_none();
        if new {
            kept.wallet = Some(*wallet);
            kept::write(&self.root, &kept)?;
        }
        Ok(new)
    }

    /// The chain does not have it and never will.
    fn unclaim(&self) {
        let _turn = self.chain.turn();
        let undone = kept::read(&self.root).and_then(|kept| {
            let mut kept = kept.ok_or(STOPPED)?;
            kept.wallet = None;
            kept::write(&self.root, &kept)
        });
        if let Err(why) = undone {
            capsule_core::log::line(&format!("account: a wallet's claim was not cleared: {why}"));
        }
    }

    /// Start a sign-in on the identity library's page.
    pub(crate) async fn begin_on_chain(self: &Arc<Self>) -> Result<Started, AccountError> {
        let open = self.chain.open.clone().ok_or(AccountError::NoPage)?;
        let code = waiting::code().map_err(AccountError::NotStarted)?;
        let session = connections::oauth::random(16).map_err(AccountError::NotStarted)?;
        let this = Arc::clone(self);
        // The page shows the computer's name, and the code with it.
        let name = format!("this one, with the code {code}");
        let ready = crate::blocking(move || {
            if this.account()?.is_some() {
                return Err(AccountError::SignedIn);
            }
            this.identity.person_id()?;
            let kept = {
                let _turn = this.chain.turn();
                let keys = |set| this.identity.account_keys(set).map_err(|e| e.to_string());
                kept::begin(&this.root, keys).map_err(AccountError::NotStarted)?
            };
            let chain = open().map_err(|e| {
                AccountError::NotStarted(format!("Isonomic can't use the test chain: {e}."))
            })?;
            Ok((chain, kept.device.clone(), kept.computer(name)))
        });
        let stopped = || AccountError::NotStarted(STOPPED.into());
        let (chain, device, computer) = ready.await.ok_or_else(stopped)??;

        let mut current = self.lock();
        let number = self.replace(&mut current, &session)?;
        let watched = Watched {
            accounts: Arc::downgrade(self),
            number,
            device,
            chain,
        };
        let sign_in = SignIn::start(watched, computer)
            .map_err(|e| AccountError::NotStarted(e.to_string()))?;
        let started = Started {
            session,
            code,
            url: sign_in.page(),
            expires_at: self.now() + SIGN_IN_WAIT.as_secs(),
        };
        let accounts = Arc::downgrade(self);
        // A thread of its own: the runtime would wait for one of its.
        std::thread::Builder::new()
            .spawn(move || follow(&accounts, number, sign_in))
            .map_err(|e| AccountError::NotStarted(e.to_string()))?;
        self.progress.send_replace(Progress::Waiting);
        Ok(started)
    }

    /// Keep the account the chain has this computer in.
    fn keep_on_chain(&self, wallet: &Address, account: &WalletAccount) -> Result<(), String> {
        // Two sign-ins at once: the first to finish stands.
        if self.account().map_err(|e| e.to_string())?.is_some() {
            return Err(AccountError::SignedIn.to_string());
        }
        {
            let _turn = self.chain.turn();
            let mut kept = kept::read(&self.root)?.ok_or(STOPPED)?;
            kept.wallet = Some(*wallet);
            kept.update(account, self.now());
            kept::write(&self.root, &kept)?;
        }
        let shown = page::show(wallet);
        let id = self.identity.person_id().map_err(|e| e.to_string())?;
        self.keep(&Record {
            version: record::VERSION,
            id,
            address: shown.clone(),
            wallet: Some(shown),
            way: Way::Wallet,
            email: None,
            on_chain: true,
            signed_in: self.now(),
        })
    }

    /// The computers of the wallet's account the person is signed in to on
    /// a chain; `None` for another account. Read from the chain if it
    /// answers, else as they were last read.
    pub(crate) fn chain_computers(&self) -> Option<Vec<(String, u64, bool)>> {
        let record = record::read(&self.root).ok().flatten()?;
        let wallet = signed_in(&self.root).filter(|_| record.on_chain)?;
        let open = self.chain.open.as_ref().filter(|_| self.may_ask().is_ok());
        let now = open.and_then(|open| open().and_then(|chain| chain.account(&wallet)).ok());
        let _turn = self.chain.turn();
        let mut kept = kept::read(&self.root).ok().flatten()?;
        if let Some(account) = now {
            let before = kept.clone();
            kept.update(&account, self.now());
            // A chain begun anew has not this computer; signing in again
            // puts it back.
            if !kept.is_in() {
                kept = before;
            } else if kept != before {
                if let Err(why) = kept::write(&self.root, &kept) {
                    capsule_core::log::line(&format!("account: {why}"));
                }
            }
        }
        Some(kept.shown())
    }
}

/// Wait for the end of sign-in `number` and keep the account.
fn follow(accounts: &Weak<Accounts>, number: u64, sign_in: SignIn) {
    let begun = Instant::now();
    let mut why = TURNED_DOWN.to_string();
    while !sign_in.is_over() {
        let Some(accounts) = accounts.upgrade() else {
            break;
        };
        let now = accounts.lock();
        if now.number != number || now.stopped {
            break;
        }
        drop(now);
        if let Err(off) = accounts.may_ask() {
            why = off;
            break;
        }
        if begun.elapsed() > SIGN_IN_WAIT {
            why = TOO_LONG.to_string();
            break;
        }
        drop(accounts);
        std::thread::sleep(LOOK);
    }
    // Waits for a signature that is on its way to the chain.
    let outcome = sign_in.wait(Duration::ZERO);
    let Some(accounts) = accounts.upgrade() else {
        return;
    };
    let done = match outcome {
        Outcome::SignedIn { wallet, account } => {
            // A cancelled one is not kept. The wallet is written down, and
            // the next sign-in with it needs no signature.
            if !accounts.advance(number, Progress::Finishing) {
                return;
            }
            accounts.keep_on_chain(&wallet, &account)
        }
        Outcome::Cancelled => Err(why),
        Outcome::Unknown { .. } => Err(NOT_KNOWN.to_string()),
    };
    accounts.end(number, done);
}
