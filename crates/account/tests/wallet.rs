// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a wallet and signing out, through the calls the window
//! makes. The page is a stand-in: these tests answer in its place, over
//! HTTP on 127.0.0.1. The email sign-in service is the identity library's
//! in-memory stand-in. No key store, no clock but one set by hand.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use account::{service::Connect, Accounts, Page, Wire};
use broker::Account as _;
use capsule_core::ManualClock;
use iam_account::Email;
use iam_email_login::mock::MockService;
use iam_email_login::{Service, Unreachable};
use id_core::PrincipalId;
use id_eth::{owner_message, EthKey};
use id_keys::MemoryKeyStore;
use identity::{Backend, IdentityService, Person};
use isonomic_proto::account::{
    Account, AccountKind, ChangeKind, EmailBegin, EmailFinish, EmailOutcome, EmailVerify,
    GetAccount, GetMethods, OneTimeCode, SignInBegin, SignInMethod, SignInPage, SignInSession,
    SignOut, SignedIn,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use reqwest::Url;
use vault::MemoryVault;

const NOW: i64 = 1_800_000_000;
const ANA: &str = "ana@home.test";
const BEN: &str = "ben@home.test";

/// The service, and whether its answer to the last step gets lost.
struct Line(Arc<Mutex<MockService>>, Arc<AtomicBool>);

impl Service for Line {
    fn call(&mut self, request: &[u8]) -> Result<Vec<u8>, Unreachable> {
        let answer = self.0.lock().unwrap().call(request)?;
        let (asked, _) = iam_email_login::Request::open(request).unwrap();
        let last = matches!(asked.call, iam_email_login::Call::Register { .. });
        if last && self.1.load(Ordering::SeqCst) {
            return Err(Unreachable);
        }
        Ok(answer)
    }
}

/// One computer with an engine on it.
struct Computer {
    dir: tempfile::TempDir,
    login: Arc<Mutex<MockService>>,
    wire: Arc<Wire>,
    identity: IdentityService,
    network: Arc<AtomicBool>,
    lose: Arc<AtomicBool>,
}

impl Computer {
    fn new() -> Self {
        Self::with(Arc::new(Mutex::new(MockService::new(NOW as u64))))
    }

    fn with(login: Arc<Mutex<MockService>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend {
            keys: Arc::new(MemoryKeyStore::new()),
            secrets: Arc::new(MemoryVault::default()),
        };
        let clock = Arc::new(ManualClock::at(NOW));
        let capsule = "0123456789abcdef0123456789abcdef";
        let open = Box::new(move || Ok(backend.clone()));
        let person = Person::new(dir.path(), capsule, open, clock.clone());
        let identity = IdentityService::new(person);
        let page = Page::parse("http://127.0.0.1:4000/");
        let accounts = Accounts::open(dir.path(), page, identity.clone(), clock);
        let (network, lose) = (
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(false)),
        );
        let line = (Arc::clone(&login), Arc::clone(&lose));
        let connect: Connect = Arc::new(move || Box::new(Line(line.0.clone(), line.1.clone())));
        let on = Arc::clone(&network);
        let wire = Wire::new(accounts, Some(connect), move || on.load(Ordering::SeqCst));
        let wire = Arc::new(wire);
        Self {
            dir,
            login,
            wire,
            identity,
            network,
            lose,
        }
    }

    async fn get(&self) -> Account {
        match self.wire.call(Call::AccountGet(GetAccount {})).await {
            Ok(Reply::Account(account)) => account,
            other => panic!("{other:?}"),
        }
    }

    async fn page(&self) -> SignInPage {
        let method = SignInMethod::Wallet;
        let call = Call::AccountSignInBegin(SignInBegin { method });
        match self.wire.call(call).await {
            Ok(Reply::SignInPage(page)) => page,
            other => panic!("{other:?}"),
        }
    }

    /// Wait for the page's end as the window does, on a call of its own.
    fn finish(&self, page: &SignInPage) -> tokio::task::JoinHandle<Result<SignedIn, WireError>> {
        let (wire, session) = (Arc::clone(&self.wire), page.session.clone());
        tokio::spawn(async move {
            let call = Call::AccountSignInFinish(SignInSession { session });
            match wire.call(call).await? {
                Reply::SignedIn(done) => Ok(done),
                other => panic!("{other:?}"),
            }
        })
    }

    async fn wallet(&self, wallet: &EthKey) -> Result<SignedIn, WireError> {
        let page = self.page().await;
        let waiting = self.finish(&page);
        back(&page, &[("code", &signed(&page, wallet))]).await;
        waiting.await.unwrap()
    }

    async fn email(&self, email: &str) -> Result<Account, WireError> {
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
        let finish = EmailFinish { challenge };
        let call = match found.outcome {
            EmailOutcome::Existing => Call::AccountEmailJoin(finish),
            _ => Call::AccountEmailCreate(finish),
        };
        match self.wire.call(call).await? {
            Reply::Account(account) => Ok(account),
            other => panic!("{other:?}"),
        }
    }

    async fn sign_out(&self, keep_data: bool) -> Result<Account, WireError> {
        let call = Call::AccountSignOut(SignOut { keep_data });
        match self.wire.call(call).await? {
            Reply::Account(account) => Ok(account),
            other => panic!("{other:?}"),
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("identity/person.log")).unwrap()
    }
}

fn param(page: &SignInPage, name: &str) -> String {
    let url = Url::parse(&page.url).unwrap();
    let found = url.query_pairs().find(|(k, _)| k == name);
    found.unwrap().1.into_owned()
}

fn hex(bytes: &[u8]) -> String {
    let digits: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("0x{digits}")
}

/// What the page sends once `wallet` signed.
fn signed(page: &SignInPage, wallet: &EthKey) -> String {
    let id = PrincipalId::new(param(page, "id")).unwrap();
    let (address, proof) = (wallet.address(), wallet.sign_message(&owner_message(&id)));
    format!(
        r#"{{"v":2,"way":"wallet","wallet":"{}","proof":"{}"}}"#,
        hex(&address),
        hex(&proof)
    )
}

/// The browser sent back to the engine.
async fn back(page: &SignInPage, params: &[(&str, &str)]) {
    let mut url = Url::parse(&param(page, "return")).unwrap();
    url.query_pairs_mut()
        .append_pair("state", &param(page, "state"))
        .extend_pairs(params);
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    browser.get(url).send().await.unwrap();
}

#[tokio::test]
async fn a_wallet_signs_in_out_and_in_again_with_no_kit() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    let local = computer.get().await;
    let mut changes = computer.wire.changes().unwrap();

    let page = computer.page().await;
    assert_eq!(page.expires_at, NOW as u64 + 600);
    assert_eq!(param(&page, "show"), page.code);
    assert!(page.code.len() == 9 && page.code.as_bytes()[4] == b'-');
    computer.finish(&page).abort();

    let done = computer.wallet(&wallet).await.unwrap();
    assert_eq!(done.method, SignInMethod::Wallet);
    assert_eq!(
        (&done.wallet, &done.email),
        (&hex(&wallet.address()), &None)
    );
    assert_eq!(done.account.kind, AccountKind::Wallet);
    assert_eq!(done.account.address, done.wallet);
    assert_eq!(computer.get().await, done.account);
    let change = changes.try_recv().unwrap();
    assert_eq!(
        (change.what, &change.account),
        (ChangeKind::SignedIn, &done.account)
    );
    let Ok(Reply::SignInMethods(methods)) = computer
        .wire
        .call(Call::AccountMethods(GetMethods {}))
        .await
    else {
        panic!("the methods");
    };
    assert_eq!(methods.wallet.as_ref(), Some(&done.wallet));
    assert!(!methods.managed && !methods.strict);

    let log = computer.log();
    // Deleting the data is not offered yet, and says so.
    let refused = computer.sign_out(false).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    assert_eq!(computer.sign_out(true).await.unwrap(), local);
    assert_eq!(changes.try_recv().unwrap().what, ChangeKind::SignedOut);
    assert_eq!(computer.get().await, local);
    let twice = computer.sign_out(true).await.unwrap_err();
    assert_eq!(twice.code, ErrorCode::AccountRefused);

    // Neither another wallet nor an email takes the ID over.
    let other = computer.wallet(&EthKey::from_seed(&[8; 32])).await;
    assert_eq!(other.unwrap_err().code, ErrorCode::AccountRefused);
    let email = computer.email(ANA).await.unwrap_err();
    assert!(email.message.contains("wallet"), "{}", email.message);
    assert_eq!(computer.get().await, local);
    // The same wallet does, and adds nothing to the log.
    assert_eq!(computer.wallet(&wallet).await.unwrap(), done);
    assert_eq!(computer.log(), log);
}

#[tokio::test]
async fn an_email_account_signs_out_and_in_again_with_no_kit() {
    let computer = Computer::new();
    let account = computer.email(ANA).await.unwrap();
    let log = computer.log();
    assert_eq!(
        computer.sign_out(true).await.unwrap().kind,
        AccountKind::Local
    );
    // Neither another email, new or not, nor a wallet takes the ID over.
    let elsewhere = Computer::with(Arc::clone(&computer.login));
    let new = computer.email(BEN).await.unwrap_err();
    assert!(new.message.contains("another email"), "{}", new.message);
    elsewhere.email(BEN).await.unwrap();
    let taken = computer.email(BEN).await.unwrap_err();
    assert!(taken.message.contains("another email"), "{}", taken.message);
    let wallet = computer.wallet(&EthKey::from_seed(&[7; 32])).await;
    let wallet = wallet.unwrap_err();
    assert!(wallet.message.contains("your email"), "{}", wallet.message);

    assert_eq!(computer.email(ANA).await.unwrap(), account);
    assert_eq!(computer.log(), log);
}

#[tokio::test]
async fn a_wallet_does_not_take_an_id_the_email_service_may_hold() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    computer.lose.store(true, Ordering::SeqCst);
    let lost = computer.email(ANA).await.unwrap_err();
    assert_eq!(lost.code, ErrorCode::ServiceUnreachable);
    computer.lose.store(false, Ordering::SeqCst);
    let refused = computer.wallet(&wallet).await.unwrap_err();
    assert!(refused.message.contains("email"), "{}", refused.message);
    assert_eq!(computer.email(ANA).await.unwrap().kind, AccountKind::Email);
}

#[tokio::test]
async fn a_page_ends_once_and_only_for_who_waits() {
    let computer = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    let code = |ended: Result<Result<SignedIn, WireError>, _>| {
        let ended: Result<_, tokio::task::JoinError> = ended;
        ended.unwrap().unwrap_err().code
    };
    let cancel = |page: &SignInPage| {
        let session = page.session.clone();
        computer
            .wire
            .call(Call::AccountSignInCancel(SignInSession { session }))
    };

    // Turned down on the page; that page answers no other wait.
    let page = computer.page().await;
    let waiting = computer.finish(&page);
    back(&page, &[("error", "access_denied")]).await;
    assert_eq!(code(waiting.await), ErrorCode::SignInDeclined);
    assert_eq!(code(computer.finish(&page).await), ErrorCode::CodeExpired);

    // Cancelled by the window; a page of before cancels nothing.
    let next = computer.page().await;
    let waiting = computer.finish(&next);
    tokio::task::yield_now().await;
    assert!(matches!(cancel(&page).await, Ok(Reply::Done {})));
    assert!(!waiting.is_finished());
    assert_eq!(code(computer.finish(&next).await), ErrorCode::CodeExpired);
    assert!(matches!(cancel(&next).await, Ok(Reply::Done {})));
    assert_eq!(code(waiting.await), ErrorCode::SignInDeclined);

    // Replaced by a new page.
    let first = computer.page().await;
    let waiting = computer.finish(&first);
    tokio::task::yield_now().await;
    let second = computer.page().await;
    assert_eq!(code(waiting.await), ErrorCode::SignInDeclined);

    // The window went away while it waited: the page is of no use then.
    let waiting = computer.finish(&second);
    tokio::task::yield_now().await;
    waiting.abort();
    let _ = waiting.await;
    let mut url = Url::parse(&param(&second, "return")).unwrap();
    url.query_pairs_mut()
        .append_pair("state", &param(&second, "state"))
        .append_pair("code", &signed(&second, &wallet));
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let _ = browser.get(url).send().await;
    assert_eq!(computer.get().await.kind, AccountKind::Local);

    // "Only this device" turned on while the page was open: nothing is
    // linked or kept.
    let log = computer.log();
    let page = computer.page().await;
    let waiting = computer.finish(&page);
    tokio::task::yield_now().await;
    computer.network.store(false, Ordering::SeqCst);
    back(&page, &[("code", &signed(&page, &wallet))]).await;
    assert_eq!(code(waiting.await), ErrorCode::RemoteDisabled);
    computer.network.store(true, Ordering::SeqCst);
    assert_eq!(computer.log(), log);

    // The page is for wallets.
    let method = SignInMethod::Email;
    let email = Call::AccountSignInBegin(SignInBegin { method });
    let refused = computer.wire.call(email).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::BadRequest);
}

#[tokio::test]
async fn a_wallet_owns_its_id_again_after_a_kit_was_restored() {
    let (first, second) = (Computer::new(), Computer::new());
    let wallet = EthKey::from_seed(&[7; 32]);
    let done = first.wallet(&wallet).await.unwrap();
    let kit = first.identity.kit_export(true).unwrap();
    let words = kit.words.to_vec();
    let restored = second.identity.kit_restore(&kit.document, &words, true);
    assert_eq!(restored.unwrap().id, kit.id);
    let entries = second.log().lines().count();
    assert_eq!(second.wallet(&wallet).await.unwrap().wallet, done.wallet);
    assert_eq!(second.log().lines().count(), entries + 1, "bound again");
}
