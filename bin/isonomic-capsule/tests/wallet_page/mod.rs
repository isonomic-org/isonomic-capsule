// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a wallet on the engine's own page, as a browser with the
//! wallet would: what the tests that sign in by wallet share.

use id_eth::EthKey;
use isonomic_client::Client;
use isonomic_proto::account::{AccountKind, SignInMethod, SignedIn};
use reqwest::Url;

use crate::whole_engine::WAIT;

pub fn hex(bytes: &[u8]) -> String {
    let digits: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("0x{digits}")
}

pub async fn sign_in(shell: &Client, wallet: &EthKey) -> SignedIn {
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
