// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a wallet, whole: the engine's own program in a test
//! build, the page it serves, and the client the window uses, on one
//! connection. This test stands in for the browser and the wallet. The
//! engine is then started again, and the person is still signed in, signs
//! out, and signs in again. A second computer, with a Capsule of its own,
//! then joins the account with the same wallet. The sign-in service is the
//! stand-in, on 127.0.0.1 with a folder of its own.

#![cfg(unix)]

// It needs an engine and a bundle, and no chats.
mod sign_in_service;
#[allow(dead_code)]
mod whole_engine;

use id_eth::EthKey;
use isonomic_client::Client;
use isonomic_proto::account::{AccountKind, SignInMethod, SignedIn};
use reqwest::Url;
use sign_in_service::sign_in_service;
use whole_engine::{Engine, WAIT};

fn main() {
    whole_engine::main(
        "a_wallet_signs_in_and_a_restart_keeps_it",
        a_wallet_signs_in_and_a_restart_keeps_it(),
    );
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

async fn a_wallet_signs_in_and_a_restart_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    whole_engine::bundle(root);
    whole_engine::write_catalogue(root).await;
    whole_engine::scratch(root);
    let port = sign_in_service(&root.join("sign-in"));
    let env = [
        ("ISONOMIC_KEY_STORE", "memory"),
        ("ISONOMIC_TEST_SIGN_IN_PORT", port.as_str()),
    ];
    let wallet = EthKey::from_seed(&[7; 32]);

    let (engine, shell) = Engine::start_with(root, &env).await;
    let done = sign_in(&shell, &wallet).await;
    assert_eq!(done.account.address, hex(&wallet.address()));
    engine.stop(&shell).await;

    let (engine, shell) = Engine::start_with(root, &env).await;
    let account = shell.account();
    assert_eq!(account.get().await.unwrap(), done.account);
    let local = account.sign_out(true).await.unwrap();
    assert_eq!(local.kind, AccountKind::Local);
    assert_eq!(sign_in(&shell, &wallet).await, done);
    engine.stop(&shell).await;

    let other = tempfile::tempdir().unwrap();
    let root = other.path();
    whole_engine::bundle(root);
    whole_engine::write_catalogue(root).await;
    whole_engine::scratch(root);
    let (engine, shell) = Engine::start_with(root, &env).await;
    let joined = sign_in(&shell, &wallet).await;
    assert_eq!(joined.account.address, done.account.address);
    let account = shell.account();
    assert_eq!(account.devices().await.unwrap().len(), 2);
    engine.stop(&shell).await;
}
