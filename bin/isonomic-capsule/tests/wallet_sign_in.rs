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
mod wallet_page;
#[allow(dead_code)]
mod whole_engine;

use id_eth::EthKey;
use isonomic_proto::account::AccountKind;
use sign_in_service::sign_in_service;
use wallet_page::{hex, sign_in};
use whole_engine::{fresh_capsule, Engine};

fn main() {
    whole_engine::main(
        "a_wallet_signs_in_and_a_restart_keeps_it",
        a_wallet_signs_in_and_a_restart_keeps_it(),
    );
}

async fn a_wallet_signs_in_and_a_restart_keeps_it() {
    let dir = fresh_capsule().await;
    let root = dir.path();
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

    let other = fresh_capsule().await;
    let root = other.path();
    let (engine, shell) = Engine::start_with(root, &env).await;
    let joined = sign_in(&shell, &wallet).await;
    assert_eq!(joined.account.address, done.account.address);
    let account = shell.account();
    assert_eq!(account.devices().await.unwrap().len(), 2);
    engine.stop(&shell).await;
}
