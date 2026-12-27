// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A computer signed in to an email account is told when another one
//! joins (`device_joined`), once, also after a restart, and its list of
//! computers grows. The sign-in service is the identity library's
//! in-memory stand-in; the clock is set by hand. Nothing is sent.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use account::{service::Connect, Accounts, Wire};
use broker::Account as _;
use capsule_core::ManualClock;
use iam_account::Email;
use iam_email_login::mock::MockService;
use iam_email_login::{Service, Unreachable};
use id_keys::{KeyStore, MemoryKeyStore};
use identity::{Backend, IdentityService, Person};
use isonomic_proto::account::{
    Account, ChangeKind, Device, EmailBegin, EmailFinish, EmailOutcome, EmailVerify, ListDevices,
    OneTimeCode,
};
use isonomic_proto::{Call, Reply};
use vault::{MemoryVault, Vault};

const NOW: i64 = 1_800_000_000;
const ANA: &str = "ana@home.test";

#[derive(Clone)]
struct Login(Arc<Mutex<MockService>>);

struct Line(Login);

impl Service for Line {
    fn call(&mut self, request: &[u8]) -> Result<Vec<u8>, Unreachable> {
        self.0 .0.lock().unwrap().call(request)
    }
}

impl Login {
    fn new() -> Self {
        let mut mock = MockService::new(NOW as u64);
        mock.take_test_addresses_only();
        Self(Arc::new(Mutex::new(mock)))
    }

    fn connect(&self) -> Connect {
        let me = self.clone();
        Arc::new(move || Box::new(Line(me.clone())))
    }

    fn code(&self) -> String {
        let mock = self.0.lock().unwrap();
        let code = mock.last_code(&Email::parse(ANA).unwrap()).unwrap();
        code.digits().to_string()
    }
}

/// One computer: its Capsule folder and its key store.
struct Computer {
    dir: tempfile::TempDir,
    capsule: String,
    keys: Arc<dyn KeyStore>,
    secrets: Arc<dyn Vault>,
}

/// One run of the engine on a computer.
struct Engine {
    wire: Wire,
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

    fn engine(&self, login: &Login) -> Engine {
        let (keys, secrets) = (Arc::clone(&self.keys), Arc::clone(&self.secrets));
        let open = Box::new(move || {
            Ok(Backend {
                keys: Arc::clone(&keys),
                secrets: Arc::clone(&secrets),
                p256: identity::Protection::Memory,
            })
        });
        let clock = Arc::new(ManualClock::at(NOW));
        let person = Person::new(self.dir.path(), &self.capsule, open, clock.clone());
        let identity = IdentityService::new(person);
        let accounts = Accounts::open(self.dir.path(), None, identity, clock);
        let network = Arc::new(AtomicBool::new(true));
        let on = Arc::clone(&network);
        let wire = Wire::new(accounts, Some(login.connect()), move || {
            on.load(Ordering::SeqCst)
        });
        Engine { wire, network }
    }
}

impl Engine {
    async fn sign_in(&self, login: &Login) -> Account {
        login.0.lock().unwrap().advance(31);
        let begin = Call::AccountEmailBegin(EmailBegin { email: ANA.into() });
        let Ok(Reply::Challenge(sent)) = self.wire.call(begin).await else {
            panic!("a challenge");
        };
        let verify = Call::AccountEmailVerify(EmailVerify {
            challenge: sent.challenge.clone(),
            code: OneTimeCode::new(login.code()),
        });
        let Ok(Reply::EmailVerified(found)) = self.wire.call(verify).await else {
            panic!("verified");
        };
        let finish = EmailFinish {
            challenge: sent.challenge,
        };
        let call = match found.outcome {
            EmailOutcome::Existing => Call::AccountEmailJoin(finish),
            _ => Call::AccountEmailCreate(finish),
        };
        match self.wire.call(call).await {
            Ok(Reply::Account(account)) => account,
            other => panic!("{other:?}"),
        }
    }

    async fn devices(&self) -> Vec<Device> {
        match self.wire.call(Call::AccountDevices(ListDevices {})).await {
            Ok(Reply::Devices(devices)) => devices,
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn the_first_computer_is_told_once_when_another_joins() {
    let login = Login::new();
    let (first, second) = (Computer::new(1), Computer::new(2));
    let a = first.engine(&login);
    let account = a.sign_in(&login).await;
    let mut changes = a.wire.changes().unwrap();
    // Nothing joined yet.
    assert_eq!(a.wire.catch_up().await, 0);
    assert!(changes.try_recv().is_err());

    let b = second.engine(&login);
    assert_eq!(b.sign_in(&login).await, account);
    // The joining computer has nothing to be told about itself or the
    // computers before it.
    let _b_changes = b.wire.changes().unwrap();
    assert_eq!(b.wire.catch_up().await, 0);

    assert_eq!(a.devices().await.len(), 1, "not looked yet");
    assert_eq!(a.wire.catch_up().await, 1);
    let change = changes.try_recv().unwrap();
    assert_eq!(change.what, ChangeKind::DeviceJoined);
    assert_eq!(change.account.address, account.address);
    let joined = change.device.unwrap();
    assert!(!joined.this);
    let devices = a.devices().await;
    assert_eq!(devices.len(), 2);
    assert!(devices[0].this);
    assert_eq!(devices[1].fingerprint, joined.fingerprint);
    assert_eq!(b.devices().await.len(), 2);

    // Told once, and not again after a restart.
    assert_eq!(a.wire.catch_up().await, 0);
    drop(a);
    let again = first.engine(&login);
    let _changes = again.wire.changes().unwrap();
    assert_eq!(again.wire.catch_up().await, 0);
    assert_eq!(again.devices().await.len(), 2);
}

#[tokio::test]
async fn a_join_nobody_heard_is_told_at_the_next_look() {
    let login = Login::new();
    let (first, second) = (Computer::new(1), Computer::new(2));
    let a = first.engine(&login);
    a.sign_in(&login).await;
    second.engine(&login).sign_in(&login).await;

    // No window is listening, and "Only this device" is on: nothing told.
    a.network.store(false, Ordering::SeqCst);
    let mut changes = a.wire.changes().unwrap();
    assert_eq!(a.wire.catch_up().await, 0);
    a.network.store(true, Ordering::SeqCst);
    drop(changes);
    assert_eq!(a.wire.catch_up().await, 0);

    // After a restart, with the window listening, it is told.
    drop(a);
    let again = first.engine(&login);
    changes = again.wire.changes().unwrap();
    assert_eq!(again.wire.catch_up().await, 1);
    assert_eq!(changes.try_recv().unwrap().what, ChangeKind::DeviceJoined);
}

#[tokio::test]
async fn a_local_id_looks_for_nothing() {
    let login = Login::new();
    let local = Computer::new(1).engine(&login);
    let _changes = local.wire.changes().unwrap();
    assert_eq!(local.wire.catch_up().await, 0);
}
