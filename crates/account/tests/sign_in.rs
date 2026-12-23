// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in end to end against a stand-in for the web page: the engine's
//! address opened, a wallet signing this computer's ID, the browser sent
//! back to the engine's own page over HTTP, and an engine started again on
//! the same Capsule. Hermetic: in-memory key stores, a clock set by hand,
//! and nothing beyond 127.0.0.1. The real page and the real sign-in service
//! are not part of these tests.

use std::path::Path;
use std::sync::Arc;

use account::{AccountError, Accounts, Page, Progress, Started, Way};
use capsule_core::ManualClock;
use id_core::log::{replay, Role};
use id_core::PrincipalId;
use id_eth::{binding_message, bound_address, EthBinding, EthKey};
use id_keys::{KeyStore, MemoryKeyStore};
use identity::{Backend, IdentityService, OpenBackend, Person};
use reqwest::Url;
use vault::{MemoryVault, Vault};

const CAPSULE: &str = "0123456789abcdef0123456789abcdef";
const NOW: i64 = 1_800_000_000;

/// One computer: its Capsule folder and its key store, which outlive an
/// engine.
struct Computer {
    dir: tempfile::TempDir,
    keys: Arc<dyn KeyStore>,
    secrets: Arc<dyn Vault>,
}

impl Computer {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            keys: Arc::new(MemoryKeyStore::new()),
            secrets: Arc::new(MemoryVault::default()),
        }
    }

    /// Start an engine's account service on this computer.
    fn engine(&self) -> Arc<Accounts> {
        let (keys, secrets) = (Arc::clone(&self.keys), Arc::clone(&self.secrets));
        self.engine_with(Box::new(move || {
            Ok(Backend {
                keys: Arc::clone(&keys),
                secrets: Arc::clone(&secrets),
            })
        }))
    }

    fn engine_with(&self, backend: OpenBackend) -> Arc<Accounts> {
        let clock = Arc::new(ManualClock::at(NOW));
        let person = Person::new(self.dir.path(), CAPSULE, backend, clock.clone());
        let page = Page::parse("https://account.example/sign-in");
        Accounts::open(self.dir.path(), page, IdentityService::new(person), clock)
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join("identity").join(name)
    }

    fn log(&self) -> Vec<id_core::Signed> {
        read_log(&self.file("person.log"))
    }
}

fn read_log(path: &Path) -> Vec<id_core::Signed> {
    let text = std::fs::read_to_string(path).unwrap();
    text.lines()
        .map(|l| id_core::Signed::from_bytes(&unhex(l)).unwrap())
        .collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    let digits: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("0x{digits}")
}

/// What the page was opened with.
struct Opened {
    id: String,
    back: String,
    state: String,
}

fn open(started: &Started) -> Opened {
    let url = Url::parse(&started.url).unwrap();
    assert_eq!(url.host_str(), Some("account.example"));
    let get = |k: &str| {
        let mut found = url.query_pairs().filter(|(name, _)| name == k);
        found.next().unwrap().1.into_owned()
    };
    assert_eq!(get("v"), "1");
    assert!(get("return").starts_with("http://127.0.0.1:"));
    Opened {
        id: get("id"),
        back: get("return"),
        state: get("state"),
    }
}

/// The page's answer, with `wallet`'s signature over `id`.
fn answer(id: &str, wallet: &EthKey, email: Option<&str>) -> String {
    let message = binding_message(&PrincipalId::new(id).unwrap());
    let way = if email.is_some() { "email" } else { "wallet" };
    let mut out = format!(
        r#"{{"v":1,"way":"{way}","wallet":"{}","proof":"{}""#,
        hex(&wallet.address()),
        hex(&wallet.sign_message(&message))
    );
    if let Some(email) = email {
        out.push_str(&format!(r#","email":"{email}""#));
    }
    out + "}"
}

/// The browser sent back to the engine; what the person then sees.
async fn back(page: &Opened, params: &[(&str, &str)]) -> String {
    let mut url = Url::parse(&page.back).unwrap();
    url.query_pairs_mut().extend_pairs(params);
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let shown = browser.get(url).send().await.unwrap();
    shown.text().await.unwrap()
}

async fn sign_in(engine: &Arc<Accounts>, wallet: &EthKey, email: Option<&str>) -> String {
    let page = open(&engine.begin().await.unwrap());
    let code = answer(&page.id, wallet, email);
    back(&page, &[("state", &page.state), ("code", &code)]).await
}

#[tokio::test]
async fn both_ways_sign_in_and_a_restart_keeps_the_account() {
    for email in [Some("name@example.com"), None] {
        let computer = Computer::new();
        let wallet = EthKey::from_seed(&[7; 32]);
        let engine = computer.engine();
        assert_eq!(engine.account(), Ok(None));

        let shown = sign_in(&engine, &wallet, email).await;
        assert!(shown.contains("You're signed in"), "{shown}");
        let account = engine.account().unwrap().unwrap();
        assert_eq!(account.wallet, Some(hex(&wallet.address())));
        assert_eq!(Some(&account.address), account.wallet.as_ref());
        assert_eq!(account.email.as_deref(), email);
        let way = if email.is_some() {
            Way::Email
        } else {
            Way::Wallet
        };
        assert_eq!((account.way, account.signed_in), (way, NOW as u64));
        assert_eq!(*engine.progress().borrow(), Progress::Idle);
        assert_eq!(engine.begin().await, Err(AccountError::SignedIn));

        // Anyone can check the link from the log alone. The kit's key still
        // stands, and exactly one device key may sign next.
        let state = replay(&computer.log(), &[&EthBinding]).unwrap();
        assert_eq!(
            (state.seq, bound_address(&state)),
            (1, Some(wallet.address()))
        );
        let roles: Vec<Role> = state.next.iter().map(|c| c.role).collect();
        assert_eq!(roles, [Role::Recovery, Role::Device]);

        // An engine started again reads it back without the key store.
        drop(engine);
        let again = computer.engine_with(Box::new(|| Err("not asked".into())));
        assert_eq!(again.account(), Ok(Some(account)));
    }
}

#[tokio::test]
async fn a_signature_for_another_id_or_by_another_wallet_changes_nothing() {
    let computer = Computer::new();
    let engine = computer.engine();
    let (wallet, other) = (EthKey::from_seed(&[7; 32]), EthKey::from_seed(&[8; 32]));
    let elsewhere = open(&Computer::new().engine().begin().await.unwrap()).id;

    let page = open(&engine.begin().await.unwrap());
    let before = std::fs::read(computer.file("person.log")).unwrap();
    let not_ours = answer(&elsewhere, &wallet, None);
    let not_its =
        answer(&page.id, &wallet, None).replace(&hex(&wallet.address()), &hex(&other.address()));
    for code in [not_ours.as_str(), not_its.as_str(), "good"] {
        let page = open(&engine.begin().await.unwrap());
        let shown = back(&page, &[("state", &page.state), ("code", code)]).await;
        assert!(shown.contains("did not finish"), "{shown}");
        assert!(matches!(&*engine.progress().borrow(), Progress::Failed(_)));
        assert_eq!(engine.account(), Ok(None));
    }
    assert_eq!(std::fs::read(computer.file("person.log")).unwrap(), before);

    // The person can try again.
    sign_in(&engine, &wallet, None).await;
    assert!(engine.account().unwrap().is_some());
}

#[tokio::test]
async fn only_the_current_sign_ins_own_return_counts() {
    let computer = Computer::new();
    let engine = computer.engine();
    let wallet = EthKey::from_seed(&[7; 32]);

    // Another page on this computer guesses at the return.
    let page = open(&engine.begin().await.unwrap());
    let code = answer(&page.id, &wallet, None);
    let shown = back(&page, &[("state", "guess"), ("code", &code)]).await;
    assert!(shown.contains("did not finish"));
    assert_eq!(*engine.progress().borrow(), Progress::Waiting);

    // The person turns it down on the page.
    back(&page, &[("state", &page.state), ("error", "access_denied")]).await;
    let turned_down = Progress::Failed("The sign-in was turned down.".into());
    assert_eq!(*engine.progress().borrow(), turned_down);
    assert!(!engine.cancel());

    // A new one replaces the one waiting, with a state of its own.
    let first = open(&engine.begin().await.unwrap());
    let second = open(&engine.begin().await.unwrap());
    assert_ne!(first.state, second.state);
    let shown = back(&second, &[("state", &first.state), ("code", &code)]).await;
    assert!(shown.contains("did not finish"));

    // Cancelled, none waits.
    assert!(engine.cancel());
    assert_eq!(*engine.progress().borrow(), Progress::Idle);
    assert_eq!(engine.account(), Ok(None));
}

#[tokio::test]
async fn an_account_counts_only_with_its_wallet_in_the_log() {
    let computer = Computer::new();
    let engine = computer.engine();
    let wallet = EthKey::from_seed(&[7; 32]);
    sign_in(&engine, &wallet, None).await;
    let kept = std::fs::read_to_string(computer.file("account.json")).unwrap();

    // The file names a wallet the log does not bind.
    let claimed = kept.replace(&hex(&wallet.address()), &hex(&[9; 20]));
    std::fs::write(computer.file("account.json"), claimed).unwrap();
    assert_eq!(engine.account(), Ok(None));
    // The file is damaged, or gone: signing in with the wallet already
    // linked keeps the account again and adds nothing to the log.
    std::fs::write(computer.file("account.json"), "{").unwrap();
    assert_eq!(engine.account(), Ok(None));
    // Another wallet is refused: the ID would change accounts unasked.
    let other = EthKey::from_seed(&[8; 32]);
    let shown = sign_in(&engine, &other, Some("name@example.com")).await;
    assert!(shown.contains("did not finish"), "{shown}");
    sign_in(&engine, &wallet, None).await;
    assert!(engine.account().unwrap().is_some());
    assert_eq!(computer.log().len(), 2);
}

#[tokio::test]
async fn an_account_that_cannot_be_kept_is_not_shown_as_signed_in() {
    let computer = Computer::new();
    let engine = computer.engine();
    let wallet = EthKey::from_seed(&[7; 32]);
    // A folder where the file goes.
    std::fs::create_dir_all(computer.file("account.json").join("x")).unwrap();
    let shown = sign_in(&engine, &wallet, None).await;
    assert!(shown.contains("did not finish"), "{shown}");
    assert!(matches!(&*engine.progress().borrow(), Progress::Failed(_)));
    std::fs::remove_dir_all(computer.file("account.json")).unwrap();
    sign_in(&engine, &wallet, None).await;
    assert!(engine.account().unwrap().is_some());
}

#[tokio::test]
async fn with_no_page_set_nobody_can_sign_in() {
    let computer = Computer::new();
    let clock = Arc::new(ManualClock::at(NOW));
    let person = Person::new(
        computer.dir.path(),
        CAPSULE,
        identity::memory_backend(),
        clock.clone(),
    );
    let accounts = Accounts::open(
        computer.dir.path(),
        None,
        IdentityService::new(person),
        clock,
    );
    assert_eq!(accounts.begin().await, Err(AccountError::NoPage));
    assert!(!computer.file("person.log").exists());
}
