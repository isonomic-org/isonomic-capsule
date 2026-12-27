// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with an email code, through the calls the window makes: a new
//! address, a second computer, answers that are lost, refusals, and engines
//! started again on the same Capsule. The sign-in service is the identity
//! library's in-memory stand-in; the clock is set by hand. Nothing is sent.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use account::{service::Connect, Accounts, Wire};
use broker::Account as _;
use capsule_core::ManualClock;
use iam_account::Email;
use iam_email_login::mock::MockService;
use iam_email_login::{Service, Unreachable};
use id_keys::{KeyStore, MemoryKeyStore};
use identity::kit::{KitError, KitStep, RecoveryError};
use identity::{Backend, IdentityService, Person};
use isonomic_proto::account::{
    Account, AccountKind, Anchor, ChangeKind, EmailBegin, EmailFinish, EmailOutcome, EmailVerified,
    EmailVerify, GetAccount, GetMethods, OneTimeCode, SignInMethods,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use vault::{MemoryVault, Vault};

const NOW: i64 = 1_800_000_000;
const ANA: &str = "ana@home.test";

/// The stand-in service, and whether its next `lose` answers get lost.
#[derive(Clone)]
struct Login {
    mock: Arc<Mutex<MockService>>,
    lose: Arc<AtomicBool>,
}

struct Line(Login);

impl Service for Line {
    fn call(&mut self, request: &[u8]) -> Result<Vec<u8>, Unreachable> {
        let answer = self.0.mock.lock().unwrap().call(request)?;
        let (asked, _) = iam_email_login::Request::open(request).unwrap();
        let last = matches!(
            asked.call,
            iam_email_login::Call::Register { .. } | iam_email_login::Call::Join { .. }
        );
        if last && self.0.lose.swap(false, Ordering::SeqCst) {
            return Err(Unreachable);
        }
        Ok(answer)
    }
}

impl Login {
    fn new() -> Self {
        let mut mock = MockService::new(NOW as u64);
        mock.take_test_addresses_only();
        Self {
            mock: Arc::new(Mutex::new(mock)),
            lose: Arc::default(),
        }
    }

    fn connect(&self) -> Connect {
        let me = self.clone();
        Arc::new(move || Box::new(Line(me.clone())))
    }

    fn code(&self) -> String {
        let mock = self.mock.lock().unwrap();
        let code = mock.last_code(&Email::parse(ANA).unwrap()).unwrap();
        code.digits().to_string()
    }
}

/// One computer: its Capsule folder and its key store, which outlive an
/// engine.
struct Computer {
    dir: tempfile::TempDir,
    capsule: String,
    keys: Arc<dyn KeyStore>,
    secrets: Arc<dyn Vault>,
}

/// One run of the engine on a computer.
struct Engine {
    wire: Wire,
    identity: IdentityService,
    network: Arc<AtomicBool>,
}

impl Computer {
    fn new(n: u8) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            capsule: format!("{n:032x}"),
            keys: Arc::new(MemoryKeyStore::new()),
            secrets: Arc::new(MemoryVault::default()),
        }
    }

    fn person(&self) -> Person {
        let (keys, secrets) = (Arc::clone(&self.keys), Arc::clone(&self.secrets));
        let open = Box::new(move || {
            Ok(Backend {
                keys: Arc::clone(&keys),
                secrets: Arc::clone(&secrets),
                p256: identity::Protection::Memory,
            })
        });
        let clock = Arc::new(ManualClock::at(NOW));
        Person::new(self.dir.path(), &self.capsule, open, clock)
    }

    fn engine(&self, login: &Login) -> Engine {
        self.engine_of(self.person(), Some(login.connect()))
    }

    fn engine_of(&self, person: Person, service: Option<Connect>) -> Engine {
        let identity = IdentityService::new(person);
        let clock = Arc::new(ManualClock::at(NOW));
        let accounts = Accounts::open(self.dir.path(), None, identity.clone(), clock);
        let network = Arc::new(AtomicBool::new(true));
        let on = Arc::clone(&network);
        Engine {
            wire: Wire::new(accounts, service, move || on.load(Ordering::SeqCst)),
            identity,
            network,
        }
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join("identity").join(name)
    }

    fn entries(&self) -> usize {
        let log = std::fs::read_to_string(self.file("person.log")).unwrap();
        log.lines().count()
    }
}

impl Engine {
    async fn get(&self) -> Account {
        match self.wire.call(Call::AccountGet(GetAccount {})).await {
            Ok(Reply::Account(account)) => account,
            other => panic!("{other:?}"),
        }
    }

    async fn methods(&self) -> SignInMethods {
        match self.wire.call(Call::AccountMethods(GetMethods {})).await {
            Ok(Reply::SignInMethods(methods)) => methods,
            other => panic!("{other:?}"),
        }
    }

    async fn begin(&self, email: &str) -> Result<String, WireError> {
        let email = email.to_string();
        match self
            .wire
            .call(Call::AccountEmailBegin(EmailBegin { email }))
            .await?
        {
            Reply::Challenge(sent) => {
                assert_eq!(sent.expires_at, NOW as u64 + 600);
                assert_eq!(sent.resend_at, NOW as u64 + 30);
                Ok(sent.challenge)
            }
            other => panic!("{other:?}"),
        }
    }

    async fn verify(&self, challenge: &str, code: &str) -> Result<EmailVerified, WireError> {
        let verify = EmailVerify {
            challenge: challenge.into(),
            code: OneTimeCode::new(code),
        };
        match self.wire.call(Call::AccountEmailVerify(verify)).await? {
            Reply::EmailVerified(found) => Ok(found),
            other => panic!("{other:?}"),
        }
    }

    async fn finish(&self, challenge: &str, join: bool) -> Result<Account, WireError> {
        let finish = EmailFinish {
            challenge: challenge.into(),
        };
        let call = match join {
            true => Call::AccountEmailJoin(finish),
            false => Call::AccountEmailCreate(finish),
        };
        match self.wire.call(call).await? {
            Reply::Account(account) => Ok(account),
            other => panic!("{other:?}"),
        }
    }

    /// Ana signs in, whichever way her address asks for.
    async fn sign_in(&self, login: &Login) -> Result<Account, WireError> {
        // Past the wait for another code, by the service's clock alone.
        login.mock.lock().unwrap().advance(31);
        let sent = self
            .wire
            .call(Call::AccountEmailBegin(EmailBegin { email: ANA.into() }));
        let Reply::Challenge(sent) = sent.await? else {
            panic!("a challenge");
        };
        let found = self.verify(&sent.challenge, &login.code()).await?;
        let join = found.outcome == EmailOutcome::Existing;
        self.finish(&sent.challenge, join).await
    }
}

/// An app was approved on this computer.
fn approve_an_app(root: &Path) {
    let apps = registry::GrantStore::open(&root.join("registry.db")).unwrap();
    let apps = broker::Apps::new(apps, broker::TokenKey::fixed([1; 32]));
    let manifest = isonomic_proto::Manifest {
        id: "com.isonomic.notes".into(),
        name: "Notes".into(),
        version: "1.0.0".into(),
        icon: "notes".into(),
        capabilities: Default::default(),
        schemas: vec![],
    };
    apps.grant(&manifest).unwrap();
}

#[tokio::test]
async fn a_new_address_keeps_the_id_and_a_restart_keeps_the_account() {
    let (login, computer) = (Login::new(), Computer::new(1));
    // Data of its own does not stand in the way of a new account.
    approve_an_app(computer.dir.path());
    let engine = computer.engine(&login);
    let local = engine.get().await;
    assert_eq!(local.kind, AccountKind::Local);
    assert_eq!(engine.methods().await, SignInMethods::default());
    let mut changes = engine.wire.changes().unwrap();

    let challenge = engine.begin("ana@Home.test").await.unwrap();
    let found = engine.verify(&challenge, &login.code()).await.unwrap();
    assert_eq!((found.outcome, found.address), (EmailOutcome::New, None));
    assert_eq!(engine.get().await, local, "nothing before the last step");
    let account = engine.finish(&challenge, false).await.unwrap();

    assert_eq!(account.kind, AccountKind::Email);
    assert_eq!(account.address, local.address);
    assert_eq!(account.created, local.created);
    assert!(!account.deployed && account.anchor == Anchor::NotAnchored);
    assert_eq!(computer.entries(), 2);
    let change = changes.try_recv().unwrap();
    assert_eq!(
        (change.what, &change.account),
        (ChangeKind::SignedIn, &account)
    );
    let email = Email::parse(ANA).unwrap();
    let there = login.mock.lock().unwrap().account_of(&email).cloned();
    assert_eq!(there.unwrap().as_str(), account.address);

    // An engine started again, with no way to the service or the key store.
    let person = Person::new(
        computer.dir.path(),
        &computer.capsule,
        Box::new(|| Err("locked".into())),
        Arc::new(ManualClock::at(NOW)),
    );
    let again = computer.engine_of(person, None);
    assert_eq!(again.get().await, account);
    let methods = again.methods().await;
    assert_eq!(methods.email.as_deref(), Some(ANA));
    assert!(methods.managed && methods.wallet.is_none() && !methods.strict);

    // The recovery kit is still this ID's, and signing in twice is refused.
    let kit = engine.identity.kit_export(true).unwrap();
    assert_eq!(kit.id, account.address);
    let twice = engine.begin(ANA).await.unwrap_err();
    assert_eq!(twice.code, ErrorCode::AccountRefused);
    let spent = engine.finish(&challenge, false).await.unwrap_err();
    assert_eq!(spent.code, ErrorCode::AccountRefused);
}

#[tokio::test]
async fn a_second_computer_joins_and_its_own_id_is_set_aside() {
    let login = Login::new();
    let (first, second) = (Computer::new(1), Computer::new(2));
    let account = first.engine(&login).sign_in(&login).await.unwrap();
    let other_kit = Computer::new(3).engine(&login);
    other_kit.get().await;
    let other_kit = other_kit.identity.kit_export(true).unwrap();

    let engine = second.engine(&login);
    let own = engine.get().await;
    let own_log = std::fs::read(second.file("person.log")).unwrap();
    let joined = engine.sign_in(&login).await.unwrap();
    assert_eq!(joined, account);
    assert_ne!(joined.address, own.address);
    let aside: Vec<_> = std::fs::read_dir(second.dir.path().join("identity"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("replaced-")
        })
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(std::fs::read(aside[0].join("person.log")).unwrap(), own_log);
    assert!(!second.file("restoring").exists());

    // Kept, and this computer still signs for the ID after a restart.
    let again = second.engine(&login);
    assert_eq!(again.get().await, account);
    assert_eq!(again.methods().await.email.as_deref(), Some(ANA));
    assert!(second.person().signer().is_ok());
    // The kit is on the first computer; a wrong one is never given here,
    // and another ID's kit does not take the account's place.
    let kit = again.identity.kit_export(true).map(|_| ());
    assert!(matches!(kit, Err(RecoveryError::Kit(KitError::Elsewhere))));
    let words = other_kit.words.to_vec();
    let restored = again
        .identity
        .kit_restore(&other_kit.document, &words, true);
    assert!(matches!(
        restored,
        Err(RecoveryError::Kit(KitError::Linked))
    ));
}

#[tokio::test]
async fn a_computer_with_an_app_does_not_join() {
    let login = Login::new();
    let (first, second) = (Computer::new(1), Computer::new(2));
    first.engine(&login).sign_in(&login).await.unwrap();
    approve_an_app(second.dir.path());
    let engine = second.engine(&login);
    let own = engine.get().await;
    let refused = engine.sign_in(&login).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    // It says why, and what can be done instead (Desktop #284).
    assert!(
        refused.message.contains("apps or chats"),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("on its own"),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("no account yet"),
        "{}",
        refused.message
    );
    assert_eq!(engine.get().await, own);
    assert_eq!(second.entries(), 1);
}

#[tokio::test]
async fn a_lost_last_answer_is_made_good_by_signing_in_again() {
    let login = Login::new();
    let mut address = None;
    for computer in [Computer::new(1), Computer::new(2)] {
        let engine = computer.engine(&login);
        let own = engine.get().await;
        login.lose.store(true, Ordering::SeqCst);
        let lost = engine.sign_in(&login).await.unwrap_err();
        assert_eq!(lost.code, ErrorCode::ServiceUnreachable);
        assert_eq!(engine.get().await, own, "nothing changed here");

        // Started again meanwhile, too.
        let engine = computer.engine(&login);
        let account = engine.sign_in(&login).await.unwrap();
        assert_eq!(account.kind, AccountKind::Email);
        assert_eq!(
            *address.get_or_insert(account.address.clone()),
            account.address
        );
        assert_eq!(computer.engine(&login).get().await, account);
    }
    let id = id_core::PrincipalId::new(address.unwrap()).unwrap();
    let entries = login.mock.lock().unwrap().log_of(&id).unwrap().len();
    assert_eq!(entries, 3, "made, committed, and joined once");
}

#[tokio::test]
async fn an_account_whose_record_was_lost_is_signed_in_to_again() {
    let login = Login::new();
    let (first, second) = (Computer::new(1), Computer::new(2));
    let mut made = None;
    for computer in [first, second] {
        let engine = computer.engine(&login);
        let account = engine.sign_in(&login).await.unwrap();
        assert_eq!(*made.get_or_insert(account.clone()), account);
        let entries = computer.entries();
        std::fs::remove_file(computer.file("account.json")).unwrap();
        let engine = computer.engine(&login);
        assert_eq!(engine.get().await.kind, AccountKind::Local);
        assert_eq!(engine.sign_in(&login).await.unwrap(), account);
        assert_eq!(computer.entries(), entries, "nothing is added to the log");
    }
}

#[tokio::test]
async fn an_id_the_kit_brought_back_signs_in_with_its_address_again() {
    let login = Login::new();
    let (first, second) = (Computer::new(1), Computer::new(2));
    let engine = first.engine(&login);
    let account = engine.sign_in(&login).await.unwrap();
    let kit = engine.identity.kit_export(true).unwrap();

    let engine = second.engine(&login);
    let words = kit.words.to_vec();
    let restored = engine.identity.kit_restore(&kit.document, &words, true);
    assert_eq!(restored.unwrap().id, account.address);
    assert_eq!(engine.get().await.kind, AccountKind::Local);
    let again = engine.sign_in(&login).await.unwrap();
    assert_eq!(
        (again.kind, &again.address),
        (account.kind, &account.address)
    );
    assert_eq!(second.engine(&login).get().await, again);
}

#[tokio::test]
async fn a_locked_key_store_is_not_taken_for_a_kit_kept_elsewhere() {
    let (login, computer) = (Login::new(), Computer::new(1));
    computer.engine(&login).sign_in(&login).await.unwrap();
    let person = Person::new(
        computer.dir.path(),
        &computer.capsule,
        Box::new(|| Err("locked".into())),
        Arc::new(ManualClock::at(NOW)),
    );
    let kit = computer.engine_of(person, None).identity.kit_export(true);
    assert!(matches!(kit, Err(RecoveryError::Identity(_))));
}

#[tokio::test]
async fn an_engine_stopped_while_joining_has_its_own_id_back() {
    let login = Login::new();
    let (first, second) = (Computer::new(1), Computer::new(2));
    let account = first.engine(&login).sign_in(&login).await.unwrap();
    let own = second.engine(&login).get().await;

    let person = second.person().at_each_kit_step(|step| {
        assert_ne!(step, KitStep::MovedOne, "the engine stops here");
    });
    let stopped = second.engine_of(person, Some(login.connect()));
    assert!(stopped.sign_in(&login).await.is_err());
    drop(stopped);

    let engine = second.engine(&login);
    assert_eq!(engine.get().await, own);
    assert_eq!(engine.sign_in(&login).await.unwrap(), account);
}

#[tokio::test]
async fn refusals_say_why_and_change_nothing() {
    let (login, computer) = (Login::new(), Computer::new(1));
    let engine = computer.engine(&login);
    let own = engine.get().await;
    let code = |r: Result<String, WireError>| r.unwrap_err().code;

    assert_eq!(code(engine.begin("nobody").await), ErrorCode::BadRequest);
    // The stand-in takes only addresses that are nobody's.
    let real = engine.begin("someone@isonomic.com").await.unwrap_err();
    assert_eq!(real.code, ErrorCode::BadRequest);
    assert!(real.message.contains(".test") && !real.message.contains("someone"));

    let challenge = engine.begin(ANA).await.unwrap();
    let soon = engine.begin(ANA).await.unwrap_err();
    assert_eq!(soon.code, ErrorCode::RateLimited);
    assert!(soon.message.contains("30 seconds"), "{}", soon.message);

    let right = login.code();
    let wrong = if right == "000000" {
        "000001"
    } else {
        "000000"
    };
    let refused = engine.verify(&challenge, wrong).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::CodeWrong);
    assert!(refused.message.contains("4 tries"), "{}", refused.message);
    let unknown = engine.verify("ch-1", &right).await.unwrap_err();
    assert_eq!(unknown.code, ErrorCode::CodeExpired);
    let early = engine.finish(&challenge, false).await.unwrap_err();
    assert_eq!(early.code, ErrorCode::BadRequest);

    // "Only this device": nothing is asked, and reading says so.
    engine.network.store(false, Ordering::SeqCst);
    let off = engine.verify(&challenge, &right).await.unwrap_err();
    assert_eq!(off.code, ErrorCode::RemoteDisabled);
    assert_eq!(engine.get().await.anchor, Anchor::Paused);
    engine.network.store(true, Ordering::SeqCst);

    login.mock.lock().unwrap().set_offline(true);
    let away = engine.verify(&challenge, &right).await.unwrap_err();
    assert_eq!(away.code, ErrorCode::ServiceUnreachable);
    login.mock.lock().unwrap().set_offline(false);

    engine.verify(&challenge, &right).await.unwrap();
    let other = engine.finish(&challenge, true).await.unwrap_err();
    assert_eq!(other.code, ErrorCode::BadRequest);
    assert_eq!(engine.get().await, own);
    assert_eq!(computer.entries(), 1);
    // The right last step still works.
    engine.finish(&challenge, false).await.unwrap();

    // With no service, the email calls are not served; reading is.
    let without = Computer::new(2);
    let without = without.engine_of(without.person(), None);
    assert_eq!(code(without.begin(ANA).await), ErrorCode::UnknownMethod);
    assert_eq!(without.get().await.kind, AccountKind::Local);
}
