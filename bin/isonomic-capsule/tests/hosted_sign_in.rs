// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in against a hosted test sign-in service, whole: the engine's own
//! program, built with `test-sign-in`, and the client the window uses. By
//! email, with the code read from the service's test mail, then by wallet on
//! two Capsules. Each engine is stopped and started again and is still signed
//! in. Runs only when `ISONOMIC_TEST_SIGN_IN_URL` and
//! `ISONOMIC_TEST_SIGN_IN_KEY` name such a service, with made-up accounts
//! that no run used before.

#![cfg(unix)]

#[allow(dead_code)]
mod whole_engine;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use email_login_test::HostedService;
use iam_account::Email;
use id_eth::EthKey;
use isonomic_client::Client;
use isonomic_proto::account::{AccountKind, EmailOutcome, OneTimeCode, SignInMethod, SignedIn};
use reqwest::Url;
use whole_engine::{Engine, WAIT};

const URL: &str = "ISONOMIC_TEST_SIGN_IN_URL";
const KEY: &str = "ISONOMIC_TEST_SIGN_IN_KEY";

fn main() {
    if std::env::var(URL).is_err() || std::env::var(KEY).is_err() {
        println!("hosted_sign_in: skipped, {URL} and {KEY} are not set");
        return;
    }
    whole_engine::main(
        "an_email_and_a_wallet_sign_in_against_a_hosted_service",
        an_email_and_a_wallet_sign_in_against_a_hosted_service(),
    );
}

/// Different in every run, so a service that keeps accounts never saw it.
fn fresh() -> u128 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_nanos() ^ u128::from(std::process::id())
}

/// The newest code mailed to `to`, waiting for it a little.
async fn code(at: &HostedService, to: &str) -> OneTimeCode {
    let to = Email::parse(to).unwrap();
    for _ in 0..40 {
        let at = at.clone();
        let to = to.clone();
        let found = tokio::task::spawn_blocking(move || at.newest_code(&to))
            .await
            .unwrap();
        if let Some(code) = found.unwrap() {
            return OneTimeCode::new(code.digits());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("no code was mailed");
}

fn hex(bytes: &[u8]) -> String {
    let digits: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("0x{digits}")
}

async fn sign_in(shell: &Client, wallet: &EthKey) -> SignedIn {
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let account = shell.account();
    let page = account.sign_in_begin(SignInMethod::Wallet).await.unwrap();
    let url = Url::parse(&page.url).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    for (file, holds) in [
        ("", "Connect your wallet"),
        // A real browser lets the page ask the engine only with this.
        ("", "connect-src 'self'"),
        ("main.mjs", "start"),
        ("page.mjs", "personal_sign"),
    ] {
        let mut at = url.clone();
        at.set_path(file);
        let got = browser.get(at).send().await.unwrap();
        assert!(got.status().is_success(), "{file}");
        assert!(got.text().await.unwrap().contains(holds), "{file}");
    }
    let param = |name: &str| {
        let found = url.query_pairs().find(|(k, _)| k == name);
        found.unwrap().1.into_owned()
    };
    let mut ask = url.clone();
    ask.set_path("message");
    ask.query_pairs_mut()
        .clear()
        .append_pair("state", &param("state"))
        .append_pair("wallet", &hex(&wallet.address()));
    let told: serde_json::Value = browser.get(ask).send().await.unwrap().json().await.unwrap();
    let message = told["message"].as_str().unwrap_or_else(|| panic!("{told}"));
    let code = format!(
        r#"{{"v":2,"way":"wallet","wallet":"{}","proof":"{}"}}"#,
        hex(&wallet.address()),
        hex(&wallet.sign_message(message.as_bytes()))
    );
    let mut back = Url::parse(&param("return")).unwrap();
    back.query_pairs_mut()
        .append_pair("state", &param("state"))
        .append_pair("code", &code);

    let person = async {
        // While the window waits, its connection answers other calls.
        assert_eq!(account.get().await.unwrap().kind, AccountKind::Local);
        let shown = browser.get(back).send().await.unwrap();
        assert!(shown.text().await.unwrap().contains("You're signed in"));
    };
    let both = async { tokio::join!(biased; account.sign_in_finish(&page.session), person) };
    let (done, ()) = tokio::time::timeout(WAIT, both).await.expect("it ends");
    done.unwrap()
}

async fn an_email_and_a_wallet_sign_in_against_a_hosted_service() {
    let (url, key) = (std::env::var(URL).unwrap(), std::env::var(KEY).unwrap());
    let mail = {
        let (url, key) = (url.clone(), key.clone());
        tokio::task::spawn_blocking(move || HostedService::connect(&url, &key))
            .await
            .unwrap()
            .expect("the service says it is in test mode")
    };
    let env = [
        ("ISONOMIC_KEY_STORE", "memory"),
        (URL, url.as_str()),
        (KEY, key.as_str()),
    ];
    let run = fresh();

    // By email.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    whole_engine::bundle(root);
    whole_engine::write_catalogue(root).await;
    whole_engine::scratch(root);
    let address = format!("capsule-{run:x}@home.test");
    let (engine, shell) = Engine::start_with(root, &env).await;
    let account = shell.account();
    let local = account.get().await.unwrap();
    assert_eq!(local.kind, AccountKind::Local);
    let sent = account.email_begin(&address).await.unwrap();
    let found = account
        .email_verify(&sent.challenge, code(&mail, &address).await)
        .await;
    assert_eq!(found.unwrap().outcome, EmailOutcome::New);
    let made = account.email_create(&sent.challenge).await.unwrap();
    assert_eq!(made.kind, AccountKind::Email);
    println!("email: signed in");
    engine.stop(&shell).await;
    let (engine, shell) = Engine::start_with(root, &env).await;
    let account = shell.account();
    assert_eq!(account.get().await.unwrap(), made);
    assert_eq!(
        account.methods().await.unwrap().email.as_deref(),
        Some(address.as_str())
    );
    assert_eq!(account.sign_out(true).await.unwrap(), local);
    println!("email: still signed in after a restart, then signed out");
    engine.stop(&shell).await;

    // By wallet, on a Capsule of its own, then a second one joins.
    let mut seed = [0u8; 32];
    seed[..16].copy_from_slice(&run.to_be_bytes());
    seed[16] = 1;
    let wallet = EthKey::from_seed(&seed);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    whole_engine::bundle(root);
    whole_engine::write_catalogue(root).await;
    whole_engine::scratch(root);
    let (engine, shell) = Engine::start_with(root, &env).await;
    let done = sign_in(&shell, &wallet).await;
    assert_eq!(done.account.address, hex(&wallet.address()));
    println!("wallet: signed in");
    engine.stop(&shell).await;
    let (engine, shell) = Engine::start_with(root, &env).await;
    assert_eq!(shell.account().get().await.unwrap(), done.account);
    println!("wallet: still signed in after a restart");
    engine.stop(&shell).await;

    let other = tempfile::tempdir().unwrap();
    let root = other.path();
    whole_engine::bundle(root);
    whole_engine::write_catalogue(root).await;
    whole_engine::scratch(root);
    let (engine, shell) = Engine::start_with(root, &env).await;
    let joined = sign_in(&shell, &wallet).await;
    assert_eq!(joined.account.address, done.account.address);
    assert_eq!(shell.account().devices().await.unwrap().len(), 2);
    println!("wallet: a second computer joined the account");
    engine.stop(&shell).await;
}
