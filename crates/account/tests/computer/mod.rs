// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One computer with the engine's account calls on it, a browser and a
//! wallet, for the tests. The sign-in service is in memory: the identity
//! library's stand-in for email, and [`Wallets`] for wallet accounts.

#![allow(dead_code)]

#[cfg(feature = "test-sign-in")]
pub mod made_up;
pub mod phone;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use account::{service::Connect, Accounts, Page, Wire};
use broker::Account as _;
use capsule_core::ManualClock;
use iam_account::Email;
use iam_email_login::mock::MockService;
use iam_email_login::{Service, Unreachable};
use id_core::log::Log;
use id_core::{PrincipalId, PublicKey, Signer};
use id_eth::{owner_address, owner_message, EthKey};
use id_keys::MemoryKeyStore;
use identity::{Backend, IdentityService, Person, WalletAddress, WalletLogs, WalletLogsError};
use isonomic_proto::account::{
    Account, EmailBegin, EmailChangeFinish, EmailFinish, EmailOutcome, EmailRemove, EmailVerify,
    GetAccount, GetMethods, OneTimeCode, SignInBegin, SignInMethod, SignInMethods, SignInPage,
    SignInSession, SignOut, SignedIn,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use reqwest::Url;
use vault::MemoryVault;

pub const NOW: i64 = 1_800_000_000;
pub const ANA: &str = "ana@home.test";
pub const BEN: &str = "ben@home.test";

/// Keeps the key logs of wallet accounts in memory, for the tests' chain.
#[derive(Default)]
pub struct Wallets {
    logs: Mutex<Vec<Log>>,
    /// Can't be reached.
    pub away: AtomicBool,
    /// Keeps the next log, and its answer gets lost.
    pub lose: AtomicBool,
}

impl WalletLogs for Wallets {
    fn log(&self, wallet: &WalletAddress) -> Result<Option<Log>, WalletLogsError> {
        if self.away.load(Ordering::SeqCst) {
            return Err(WalletLogsError::Unreachable);
        }
        let logs = self.logs.lock().unwrap();
        let theirs = |log: &&Log| owner_address(log.state()) == Some(*wallet);
        Ok(logs.iter().find(theirs).cloned())
    }

    fn keep(&self, log: &Log) -> Result<(), WalletLogsError> {
        if self.away.load(Ordering::SeqCst) {
            return Err(WalletLogsError::Unreachable);
        }
        let mut logs = self.logs.lock().unwrap();
        let old = logs.iter().position(|kept| kept.id() == log.id());
        if let Some(old) = old.map(|at| logs.remove(at)) {
            assert!(log.entries().starts_with(old.entries()));
        }
        logs.push(log.clone());
        match self.lose.swap(false, Ordering::SeqCst) {
            true => Err(WalletLogsError::Unreachable),
            false => Ok(()),
        }
    }

    fn chain(&self) -> u64 {
        31_337
    }
}

/// Each call this computer sent the sign-in service, with the key that
/// signed it.
pub type Asked = Arc<Mutex<Vec<(iam_email_login::Call, PublicKey)>>>;

/// The service, whether its answer to the last step (registering a
/// computer or an address) gets lost, whether it can be reached at all,
/// and what was sent it.
struct Line(
    Arc<Mutex<MockService>>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    Asked,
);

impl Service for Line {
    fn call(&mut self, request: &[u8]) -> Result<Vec<u8>, Unreachable> {
        if self.2.load(Ordering::SeqCst) {
            return Err(Unreachable);
        }
        let (asked, signer) = iam_email_login::Request::open(request).unwrap();
        self.3.lock().unwrap().push((asked.call.clone(), signer));
        let answer = self.0.lock().unwrap().call(request)?;
        let last = matches!(
            asked.call,
            iam_email_login::Call::Register { .. } | iam_email_login::Call::AddEmail { .. }
        );
        if last && self.1.load(Ordering::SeqCst) {
            return Err(Unreachable);
        }
        Ok(answer)
    }
}

/// One computer with an engine on it.
pub struct Computer {
    pub dir: tempfile::TempDir,
    pub login: Arc<Mutex<MockService>>,
    pub wallets: Arc<Wallets>,
    pub accounts: Arc<Accounts>,
    pub wire: Arc<Wire>,
    pub identity: IdentityService,
    pub network: Arc<AtomicBool>,
    pub lose: Arc<AtomicBool>,
    /// The sign-in service can't be reached.
    pub away: Arc<AtomicBool>,
    pub asked: Asked,
    backend: Backend,
    connect: Connect,
}

impl Computer {
    pub fn new() -> Self {
        let login = MockService::new(NOW as u64);
        Self::with(Arc::new(Mutex::new(login)), Arc::default())
    }

    /// A computer that signs in with wallets on `chain`.
    #[cfg(feature = "test-sign-in")]
    pub fn on_chain(chain: &made_up::MadeUp) -> Self {
        let login = Arc::new(Mutex::new(MockService::new(NOW as u64)));
        let open = chain.open();
        Self::build(login, Arc::default(), |root, identity, clock| {
            Accounts::open_on_chain(root, open, identity, clock)
        })
    }

    /// Another computer, of a person who uses the same service.
    pub fn another(&self) -> Self {
        Self::with(Arc::clone(&self.login), Arc::clone(&self.wallets))
    }

    fn with(login: Arc<Mutex<MockService>>, wallets: Arc<Wallets>) -> Self {
        let logs = Some(Arc::clone(&wallets) as Arc<dyn WalletLogs>);
        Self::build(login, wallets, |root, identity, clock| {
            let page = Page::parse("http://127.0.0.1:4000/");
            Accounts::open_with(root, page, logs, identity, clock)
        })
    }

    fn build(
        login: Arc<Mutex<MockService>>,
        wallets: Arc<Wallets>,
        open: impl FnOnce(&Path, IdentityService, Arc<ManualClock>) -> Arc<Accounts>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend {
            keys: Arc::new(MemoryKeyStore::new()),
            secrets: Arc::new(MemoryVault::default()),
            p256: identity::Protection::Memory,
        };
        let clock = Arc::new(ManualClock::at(NOW));
        let identity = identity_of(dir.path(), &backend, &clock);
        let accounts = open(dir.path(), identity.clone(), clock);
        let (network, lose, away) = (
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let asked = Asked::default();
        let line = (Arc::clone(&login), Arc::clone(&lose), Arc::clone(&away));
        let sent = Arc::clone(&asked);
        let connect: Connect = Arc::new(move || {
            let (login, lose, away) = (line.0.clone(), line.1.clone(), line.2.clone());
            Box::new(Line(login, lose, away, Arc::clone(&sent)))
        });
        let on = Arc::clone(&network);
        let wire = Wire::new(Arc::clone(&accounts), Some(connect.clone()), move || {
            on.load(Ordering::SeqCst)
        });
        let wire = Arc::new(wire);
        Self {
            backend,
            connect,
            dir,
            login,
            wallets,
            accounts,
            wire,
            identity,
            network,
            lose,
            away,
            asked,
        }
    }

    /// The device key of this computer's own ID.
    pub fn own_key(&self) -> PublicKey {
        let clock = Arc::new(ManualClock::at(NOW));
        let person = person_of(self.dir.path(), &self.backend, &clock);
        person.signer().unwrap().1.public_key()
    }

    /// The calls sent the sign-in service since the last look, each with
    /// the key that signed it.
    pub fn sent(&self) -> Vec<(iam_email_login::Call, PublicKey)> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    pub async fn get(&self) -> Account {
        match self.wire.call(Call::AccountGet(GetAccount {})).await {
            Ok(Reply::Account(account)) => account,
            other => panic!("{other:?}"),
        }
    }

    pub async fn page(&self) -> SignInPage {
        let method = SignInMethod::Wallet;
        let call = Call::AccountSignInBegin(SignInBegin { method });
        match self.wire.call(call).await {
            Ok(Reply::SignInPage(page)) => page,
            other => panic!("{other:?}"),
        }
    }

    /// Wait for the page's end as the window does, on a call of its own.
    pub fn finish(
        &self,
        page: &SignInPage,
    ) -> tokio::task::JoinHandle<Result<SignedIn, WireError>> {
        let (wire, session) = (Arc::clone(&self.wire), page.session.clone());
        tokio::spawn(async move {
            let call = Call::AccountSignInFinish(SignInSession { session });
            match wire.call(call).await? {
                Reply::SignedIn(done) => Ok(done),
                other => panic!("{other:?}"),
            }
        })
    }

    pub async fn wallet(&self, wallet: &EthKey) -> Result<SignedIn, WireError> {
        let page = self.page().await;
        let waiting = self.finish(&page);
        let (accounts, state, address) = (
            Arc::clone(&self.accounts),
            param(&page, "state"),
            wallet.address(),
        );
        let asked = tokio::task::spawn_blocking(move || accounts.message(&state, &address));
        let code = match asked.await.unwrap() {
            Ok(message) => answer(wallet, message.as_bytes()),
            // The page shows why, and the person cancels.
            Err(why) => {
                back(&page, &[("error", "access_denied")]).await;
                assert!(waiting.await.unwrap().is_err());
                return Err(WireError::new(ErrorCode::AccountRefused, why));
            }
        };
        back(&page, &[("code", &code)]).await;
        waiting.await.unwrap()
    }

    /// This computer's engine started again over the same Capsule and
    /// keys, with the sign-in service or with none, its network on.
    pub fn again(&self, service: bool) -> Wire {
        let clock = Arc::new(ManualClock::at(NOW));
        let identity = identity_of(self.dir.path(), &self.backend, &clock);
        let accounts = Accounts::open(self.dir.path(), None, identity, clock);
        let connect = service.then(|| self.connect.clone());
        Wire::new(accounts, connect, || true)
    }

    /// A code sent to `email` and checked: its challenge, and whether the
    /// address has an account.
    pub async fn verified(&self, email: &str) -> Result<(String, EmailOutcome), WireError> {
        self.login.lock().unwrap().advance(31);
        let begin = EmailBegin {
            email: email.into(),
        };
        let Reply::Challenge(sent) = self.wire.call(Call::AccountEmailBegin(begin)).await? else {
            panic!("a challenge");
        };
        let code = {
            let login = self.login.lock().unwrap();
            let code = login.last_code(&Email::parse(email).unwrap()).unwrap();
            OneTimeCode::new(code.digits())
        };
        let challenge = sent.challenge;
        let verify = Call::AccountEmailVerify(EmailVerify {
            challenge: challenge.clone(),
            code,
        });
        let Reply::EmailVerified(found) = self.wire.call(verify).await? else {
            panic!("a found account or none");
        };
        Ok((challenge, found.outcome))
    }

    pub async fn email(&self, email: &str) -> Result<Account, WireError> {
        let (challenge, outcome) = self.verified(email).await?;
        let finish = EmailFinish { challenge };
        let call = match outcome {
            EmailOutcome::Existing => Call::AccountEmailJoin(finish),
            _ => Call::AccountEmailCreate(finish),
        };
        match self.wire.call(call).await? {
            Reply::Account(account) => Ok(account),
            other => panic!("{other:?}"),
        }
    }

    pub async fn sign_out(&self, keep_data: bool) -> Result<Account, WireError> {
        let call = Call::AccountSignOut(SignOut { keep_data });
        match self.wire.call(call).await? {
            Reply::Account(account) => Ok(account),
            other => panic!("{other:?}"),
        }
    }

    /// The person confirmed saving the recovery kit.
    pub fn kit_saved(&self) {
        self.identity.person_id().unwrap();
        self.identity.kit_export(true).unwrap();
        self.identity.kit_saved().unwrap();
    }

    /// The code the service last sent to `email`.
    pub fn code_to(&self, email: &str) -> OneTimeCode {
        let login = self.login.lock().unwrap();
        let code = login.last_code(&Email::parse(email).unwrap()).unwrap();
        OneTimeCode::new(code.digits())
    }

    /// A code that is not `right`.
    pub fn wrong(right: &OneTimeCode) -> OneTimeCode {
        OneTimeCode::new(if right.reveal() == "000000" {
            "111111"
        } else {
            "000000"
        })
    }

    pub async fn methods(&self) -> SignInMethods {
        match self.wire.call(Call::AccountMethods(GetMethods {})).await {
            Ok(Reply::SignInMethods(methods)) => methods,
            other => panic!("{other:?}"),
        }
    }

    /// Ask for a code to add `email` to the wallet account; gives the
    /// challenge.
    pub async fn add_email_begin(&self, email: &str) -> Result<String, WireError> {
        self.login.lock().unwrap().advance(31);
        let begin = EmailBegin {
            email: email.into(),
        };
        match self.wire.call(Call::AccountEmailAddBegin(begin)).await? {
            Reply::Challenge(sent) => Ok(sent.challenge),
            other => panic!("{other:?}"),
        }
    }

    pub async fn add_email_finish(
        &self,
        challenge: &str,
        code: OneTimeCode,
    ) -> Result<Reply, WireError> {
        let add = EmailVerify {
            challenge: challenge.into(),
            code,
        };
        self.wire.call(Call::AccountEmailAddFinish(add)).await
    }

    /// Add `email` to the wallet account, with the code sent to it.
    pub async fn add_email(&self, email: &str) -> Result<Reply, WireError> {
        let challenge = self.add_email_begin(email).await?;
        self.add_email_finish(&challenge, self.code_to(email)).await
    }

    /// Ask to change the wallet account's email to `email`; gives the
    /// challenge.
    pub async fn change_email_begin(&self, email: &str) -> Result<String, WireError> {
        self.login.lock().unwrap().advance(31);
        let begin = EmailBegin {
            email: email.into(),
        };
        match self.wire.call(Call::AccountEmailChangeBegin(begin)).await? {
            Reply::Challenge(sent) => {
                assert_eq!(sent.email.as_deref(), Some(email));
                Ok(sent.challenge)
            }
            other => panic!("{other:?}"),
        }
    }

    pub async fn change_email_finish(
        &self,
        challenge: &str,
        code: OneTimeCode,
        old_code: OneTimeCode,
    ) -> Result<SignInMethods, WireError> {
        let finish = EmailChangeFinish {
            challenge: challenge.into(),
            code,
            old_code,
        };
        match self
            .wire
            .call(Call::AccountEmailChangeFinish(finish))
            .await?
        {
            Reply::SignInMethods(methods) => Ok(methods),
            other => panic!("{other:?}"),
        }
    }

    pub async fn remove_email(&self) -> Result<SignInMethods, WireError> {
        match self
            .wire
            .call(Call::AccountEmailRemove(EmailRemove {}))
            .await?
        {
            Reply::SignInMethods(methods) => Ok(methods),
            other => panic!("{other:?}"),
        }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("identity/person.log")).unwrap()
    }
}

fn identity_of(root: &Path, backend: &Backend, clock: &Arc<ManualClock>) -> IdentityService {
    IdentityService::new(person_of(root, backend, clock))
}

fn person_of(root: &Path, backend: &Backend, clock: &Arc<ManualClock>) -> Person {
    let (backend, clock) = (backend.clone(), Arc::clone(clock));
    let capsule = "0123456789abcdef0123456789abcdef";
    let keys = Box::new(move || Ok(backend.clone()));
    Person::new(root, capsule, keys, clock)
}

pub fn param(page: &SignInPage, name: &str) -> String {
    let url = Url::parse(&page.url).unwrap();
    let found = url.query_pairs().find(|(k, _)| k == name);
    found.unwrap().1.into_owned()
}

pub fn hex(bytes: &[u8]) -> String {
    let digits: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("0x{digits}")
}

/// What the page sends once `wallet` signed.
pub fn signed(page: &SignInPage, wallet: &EthKey) -> String {
    let id = PrincipalId::new(param(page, "id")).unwrap();
    answer(wallet, &owner_message(&id))
}

/// The page's answer once `wallet` signed `message`.
fn answer(wallet: &EthKey, message: &[u8]) -> String {
    let (address, proof) = (wallet.address(), wallet.sign_message(message));
    format!(
        r#"{{"v":2,"way":"wallet","wallet":"{}","proof":"{}"}}"#,
        hex(&address),
        hex(&proof)
    )
}

/// The browser sent back to the engine.
pub async fn back(page: &SignInPage, params: &[(&str, &str)]) {
    let mut url = Url::parse(&param(page, "return")).unwrap();
    url.query_pairs_mut()
        .append_pair("state", &param(page, "state"))
        .extend_pairs(params);
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    browser.get(url).send().await.unwrap();
}
