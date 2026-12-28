// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A computer already in use (an approved app, a chat and a file under its
//! own ID) joins an account that exists, by email, by a wallet on the page
//! and by a phone wallet. Its own ID stays as it was, beside the account:
//! the key log, the app's token and the data are untouched, after a
//! restart and after a sign-out too. The own ID's key never asks for, or
//! checks, a code to an address it does not become the account of.

mod computer;

use std::path::Path;

use account::{PhoneStatus, Purpose};
use broker::Account as _;
use computer::phone::{phone, signs, Rig};
use computer::{hex, Computer, ANA, BEN};
use iam_email_login::Call as Sent;
use id_eth::EthKey;
use isonomic_proto::account::{
    Account, AccountKind, ChangeKind, Device, EmailFinish, GetAccount, ListDevices,
};
use isonomic_proto::{Call, ErrorCode, Manifest, Reply, Token};

/// The data an app made here: what makes the computer one in use.
struct InUse {
    apps: broker::Apps,
    token: Token,
}

impl InUse {
    /// An approved app with its token, one of its chats and a stored file.
    fn on(root: &Path) -> Self {
        let db = root.join("registry.db");
        let store = registry::GrantStore::open(&db).unwrap();
        let apps = broker::Apps::new(store, broker::TokenKey::fixed([1; 32]));
        let token = apps.grant(&notes()).unwrap();
        let sql = rusqlite::Connection::open(&db).unwrap();
        let chat = "INSERT INTO sessions VALUES ('chat-1', 'com.isonomic.notes', '{}')";
        sql.execute(chat, []).unwrap();
        let file = "INSERT INTO blobs VALUES ('blob-1', NULL, 'text/plain', 5, 0)";
        sql.execute(file, []).unwrap();
        Self { apps, token }
    }

    /// The app's token still opens it, and its chat and file are there.
    fn still_works(&self, root: &Path) {
        assert_eq!(self.apps.manifest(&self.token).unwrap().id, notes().id);
        let sql = rusqlite::Connection::open(root.join("registry.db")).unwrap();
        for table in ["sessions", "blobs"] {
            let count = format!("SELECT count(*) FROM {table}");
            let n: i64 = sql.query_row(&count, [], |r| r.get(0)).unwrap();
            assert_eq!(n, 1, "{table}");
        }
    }
}

fn notes() -> Manifest {
    Manifest {
        id: "com.isonomic.notes".into(),
        name: "Notes".into(),
        version: "1.0.0".into(),
        icon: "notes".into(),
        capabilities: Default::default(),
        schemas: vec![],
    }
}

/// What stays of the own ID: its key log, byte for byte, and the ID.
struct Own {
    log: String,
    id: String,
}

impl Own {
    fn of(computer: &Computer) -> Self {
        let id = computer.identity.person_id().unwrap();
        Self {
            log: computer.log(),
            id,
        }
    }

    fn is_kept(&self, computer: &Computer) {
        assert_eq!(computer.identity.person_id().unwrap(), self.id);
        assert_eq!(computer.log(), self.log);
        let names = std::fs::read_dir(computer.dir.path().join("identity")).unwrap();
        let aside = names
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .any(|name| name.starts_with("replaced-"));
        assert!(!aside, "nothing set aside");
    }
}

async fn devices(wire: &account::Wire) -> Vec<Device> {
    match wire.call(Call::AccountDevices(ListDevices {})).await {
        Ok(Reply::Devices(devices)) => devices,
        other => panic!("{other:?}"),
    }
}

async fn get(wire: &account::Wire) -> Account {
    match wire.call(Call::AccountGet(GetAccount {})).await {
        Ok(Reply::Account(account)) => account,
        other => panic!("{other:?}"),
    }
}

fn joined_folder(computer: &Computer, name: &str) -> bool {
    computer.dir.path().join("identity").join(name).is_dir()
}

/// What this computer sent the sign-in service since the last look: how
/// many codes it asked for, and the calls its own ID's key signed.
fn sent(computer: &Computer) -> (usize, Vec<Sent>) {
    let own = computer.own_key();
    let sent = computer.sent();
    let codes = sent
        .iter()
        .filter(|(call, _)| matches!(call, Sent::Begin { .. }));
    let by_own = sent.iter().filter(|(_, key)| *key == own);
    (
        codes.count(),
        by_own.map(|(call, _)| call.clone()).collect(),
    )
}

/// One code joins the address's account beside the own ID, whose key
/// sends the sign-in service nothing.
async fn email_beside(computer: &Computer) -> Account {
    sent(computer);
    let joined = computer.email(ANA).await.unwrap();
    let (codes, by_own) = sent(computer);
    assert_eq!(codes, 1);
    assert!(by_own.is_empty(), "{by_own:?}");
    joined
}

/// A new address makes the own ID its account by two codes: the first,
/// asked for with a key made for an account beside it, finds no account
/// and the own ID's key sends nothing; the second is the own ID's.
async fn email_own(computer: &Computer, email: &str) -> Account {
    sent(computer);
    let first = computer.email(email).await.unwrap_err();
    assert_eq!(first.code, ErrorCode::CodeExpired);
    assert!(first.message.contains("one more code"), "{}", first.message);
    assert_eq!(computer.get().await.kind, AccountKind::Local);
    let (codes, by_own) = sent(computer);
    assert_eq!(codes, 1);
    assert!(by_own.is_empty(), "{by_own:?}");
    let made = computer.email(email).await.unwrap();
    let (codes, by_own) = sent(computer);
    assert_eq!(codes, 1);
    assert!(
        matches!(by_own.first(), Some(Sent::Begin { .. })),
        "{by_own:?}"
    );
    made
}

#[tokio::test]
async fn an_email_account_is_joined_beside_a_computer_in_use() {
    let first = Computer::new();
    let account = first.email(ANA).await.unwrap();
    let second = first.another();
    let data = InUse::on(second.dir.path());
    let own = Own::of(&second);
    let mut told = first.wire.changes().unwrap();

    let joined = email_beside(&second).await;
    assert_eq!(
        (joined.address.as_str(), joined.kind),
        (account.address.as_str(), AccountKind::Email)
    );
    assert_eq!(second.get().await, joined);
    own.is_kept(&second);
    data.still_works(second.dir.path());
    assert!(joined_folder(&second, "joined"));
    let both = devices(&second.wire).await;
    assert_eq!(both.len(), 2);
    let this = both.iter().find(|d| d.this).unwrap().fingerprint.clone();
    assert!(!devices(&first.wire)
        .await
        .iter()
        .any(|d| d.fingerprint == this));
    // The first computer is told of the second, by the key it joined by.
    assert_eq!(first.wire.catch_up().await, 1);
    let change = told.try_recv().unwrap();
    assert_eq!(change.what, ChangeKind::DeviceJoined);
    assert_eq!(change.device.unwrap().fingerprint, this);

    // Both kept after a restart, with no service and no key store asked.
    let again = second.again(false);
    assert_eq!(get(&again).await, joined);
    assert_eq!(
        second.identity.email_login().unwrap(),
        Some(joined.address.clone())
    );
    own.is_kept(&second);

    // Signing out forgets the account alone; the own ID works on.
    let out = second.sign_out(true).await.unwrap();
    assert_eq!(
        (out.kind, out.address.as_str()),
        (AccountKind::Local, own.id.as_str())
    );
    own.is_kept(&second);
    data.still_works(second.dir.path());
    assert!(!joined_folder(&second, "joined") && joined_folder(&second, "joined-left-1"));
    assert_eq!(devices(&second.wire).await.len(), 1);

    // In again, by keys never used before.
    let back = email_beside(&second).await;
    assert_eq!(back.address, account.address);
    let three = devices(&second.wire).await;
    assert_eq!(three.len(), 3);
    assert!(!three.iter().any(|d| d.this && d.fingerprint == this));
    own.is_kept(&second);
}

#[tokio::test]
async fn a_computer_in_use_by_the_time_it_joins_asks_for_one_more_code() {
    let first = Computer::new();
    let account = first.email(ANA).await.unwrap();
    let second = first.another();
    let own = Own::of(&second);
    // Not in use when the code was asked for, with the own ID's key.
    let (challenge, _) = second.verified(ANA).await.unwrap();
    let data = InUse::on(second.dir.path());
    let join = Call::AccountEmailJoin(EmailFinish { challenge });
    let asked = second.wire.call(join).await.unwrap_err();
    assert_eq!(asked.code, ErrorCode::CodeExpired);
    for words in ["apps or chats", "own Isonomic ID", "one more code"] {
        assert!(asked.message.contains(words), "{}", asked.message);
    }
    assert_eq!(second.get().await.kind, AccountKind::Local);
    assert_eq!(email_beside(&second).await.address, account.address);
    own.is_kept(&second);
    data.still_works(second.dir.path());
}

#[tokio::test]
async fn a_wallet_account_is_joined_beside_a_computer_in_use() {
    let first = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    let done = first.wallet(&wallet).await.unwrap();
    let _told = first.wire.changes().unwrap();
    assert_eq!(first.wire.catch_up().await, 0, "nothing joined yet");
    let second = first.another();
    let data = InUse::on(second.dir.path());
    let own = Own::of(&second);

    let joined = second.wallet(&wallet).await.unwrap();
    assert_eq!(joined.account.address, done.account.address);
    assert_eq!(joined.account.kind, AccountKind::Wallet);
    own.is_kept(&second);
    data.still_works(second.dir.path());
    assert_eq!(devices(&second.wire).await.len(), 2);
    assert_eq!(first.wire.catch_up().await, 1);
    assert_eq!(get(&second.again(false)).await, joined.account);

    second.sign_out(true).await.unwrap();
    assert_eq!(second.get().await.address, own.id);
    own.is_kept(&second);
    data.still_works(second.dir.path());
    let back = second.wallet(&wallet).await.unwrap();
    assert_eq!(back.account, joined.account);
    assert_eq!(
        devices(&second.wire).await.len(),
        3,
        "new keys after a sign-out"
    );
}

#[tokio::test]
async fn a_phone_wallet_joins_a_computer_in_use_beside_its_own_id() {
    let rig = Rig::new().await;
    let first = Computer::new();
    rig.serve(&first);
    let key = EthKey::from_seed(&[7; 32]);
    rig.run(&first, Purpose::SignUp, phone(&key, signs([7; 32])))
        .await;
    let second = first.another();
    rig.serve(&second);
    let data = InUse::on(second.dir.path());
    let own = Own::of(&second);
    let (_, states, _) = rig
        .run(&second, Purpose::Join, phone(&key, signs([7; 32])))
        .await;
    let Some(PhoneStatus::Done { account, .. }) = states.last() else {
        panic!("joined: {states:?}");
    };
    assert_eq!(account.wallet, Some(hex(&key.address())));
    assert_eq!(second.identity.computers().unwrap().len(), 2);
    own.is_kept(&second);
    data.still_works(second.dir.path());
}

#[tokio::test]
async fn a_computer_whose_data_cannot_be_checked_does_not_join() {
    let first = Computer::new();
    first.email(ANA).await.unwrap();
    let second = first.another();
    let own = Own::of(&second);
    std::fs::write(second.dir.path().join("registry.db"), b"not a database").unwrap();
    let refused = second.email(ANA).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::AccountRefused);
    assert!(
        refused.message.contains("couldn't check"),
        "{}",
        refused.message
    );
    own.is_kept(&second);
    assert!(!joined_folder(&second, "joined"));
}

#[tokio::test]
async fn a_computer_in_use_still_makes_its_own_id_an_account_by_two_codes() {
    let first = Computer::new();
    let data = InUse::on(first.dir.path());
    let own = Own::of(&first);
    let account = email_own(&first, ANA).await;
    assert_eq!(account.address, own.id);
    data.still_works(first.dir.path());
    assert!(!joined_folder(&first, "joined"));

    // The own ID is that address's account now: signing in again is one
    // code, asked for with its key.
    first.sign_out(true).await.unwrap();
    sent(&first);
    assert_eq!(first.email(ANA).await.unwrap(), account);
    let (codes, by_own) = sent(&first);
    assert_eq!(codes, 1);
    assert!(
        matches!(by_own.first(), Some(Sent::Begin { .. })),
        "{by_own:?}"
    );
}

#[tokio::test]
async fn a_wallet_account_joined_beside_keeps_its_email_with_its_own_key() {
    let first = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    first.wallet(&wallet).await.unwrap();
    let second = first.another();
    let _data = InUse::on(second.dir.path());
    second.wallet(&wallet).await.unwrap();
    sent(&second);

    second.add_email(ANA).await.unwrap();
    let challenge = second.change_email_begin(BEN).await.unwrap();
    let (new, old) = (second.code_to(BEN), second.code_to(ANA));
    second
        .change_email_finish(&challenge, new, old)
        .await
        .unwrap();
    second.remove_email().await.unwrap();
    let (codes, by_own) = sent(&second);
    assert_eq!(codes, 3);
    assert!(by_own.is_empty(), "{by_own:?}");
}

#[tokio::test]
async fn a_lost_answer_to_a_join_beside_is_made_good_by_signing_in_again() {
    let first = Computer::new();
    let wallet = EthKey::from_seed(&[7; 32]);
    first.wallet(&wallet).await.unwrap();
    let second = first.another();
    let data = InUse::on(second.dir.path());
    let own = Own::of(&second);
    // The keeper has the log with this computer in it; nothing is kept here.
    first
        .wallets
        .lose
        .store(true, std::sync::atomic::Ordering::SeqCst);
    second.wallet(&wallet).await.unwrap_err();
    assert_eq!(second.get().await.kind, AccountKind::Local);
    assert!(!joined_folder(&second, "joined"));
    // The same keys sign in again, and nothing more is added.
    let joined = second.wallet(&wallet).await.unwrap();
    assert_eq!(joined.account.kind, AccountKind::Wallet);
    assert_eq!(devices(&second.wire).await.len(), 2);
    own.is_kept(&second);
    data.still_works(second.dir.path());
}

/// The key this computer is in the account by.
async fn this_key(wire: &account::Wire) -> String {
    let found = devices(wire).await;
    found.into_iter().find(|d| d.this).unwrap().fingerprint
}

#[tokio::test]
async fn a_sign_out_stopped_after_moving_the_records_still_takes_new_keys() {
    let first = Computer::new();
    first.email(ANA).await.unwrap();
    let second = first.another();
    let _data = InUse::on(second.dir.path());
    email_beside(&second).await;
    let before = this_key(&second.wire).await;
    // Stopped after the folder was moved, before the next set was written.
    let identity = second.dir.path().join("identity");
    std::fs::rename(identity.join("joined"), identity.join("joined-left-1")).unwrap();
    assert_eq!(get(&second.again(false)).await.kind, AccountKind::Local);

    email_beside(&second).await;
    assert_ne!(this_key(&second.wire).await, before, "a set signed out of");
    assert_eq!(devices(&second.wire).await.len(), 3);
    assert!(joined_folder(&second, "joined-left-1"));
}

#[tokio::test]
async fn an_account_joined_beside_with_no_record_is_let_go_at_the_start() {
    let first = Computer::new();
    first.email(ANA).await.unwrap();
    let second = first.another();
    let data = InUse::on(second.dir.path());
    let own = Own::of(&second);
    email_beside(&second).await;
    // Stopped after the account was kept beside, before its record was.
    std::fs::remove_file(second.dir.path().join("identity/account.json")).unwrap();

    let again = second.again(false);
    assert!(!joined_folder(&second, "joined") && joined_folder(&second, "joined-left-1"));
    assert_eq!(second.identity.email_login().unwrap(), None);
    assert_eq!(devices(&again).await.len(), 1);
    own.is_kept(&second);
    // The own ID is the one to become an account now.
    let made = email_own(&second, BEN).await;
    assert_eq!(made.address, own.id);
    data.still_works(second.dir.path());
}

#[tokio::test]
async fn an_account_joined_beside_whose_record_is_not_kept_is_let_go() {
    let first = Computer::new();
    first.email(ANA).await.unwrap();
    let second = first.another();
    let _data = InUse::on(second.dir.path());
    let own = Own::of(&second);
    let record = second.dir.path().join("identity/account.json");
    std::fs::create_dir_all(&record).unwrap();

    let not_kept = second.email(ANA).await.unwrap_err();
    assert_eq!(not_kept.code, ErrorCode::IdentityUnavailable);
    assert!(!joined_folder(&second, "joined"));
    assert_eq!(second.identity.email_login().unwrap(), None);
    own.is_kept(&second);

    std::fs::remove_dir(&record).unwrap();
    email_beside(&second).await;
    assert_eq!(devices(&second.wire).await.len(), 3);
}
