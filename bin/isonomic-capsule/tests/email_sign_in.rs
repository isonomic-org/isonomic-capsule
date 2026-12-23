// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with an email code, whole: the engine's own program, built to
//! take the stand-in sign-in service, that service on 127.0.0.1 with a
//! folder of its own, and the client the window uses. The code is read from
//! the service's mailbox file. The engine is then stopped and started again,
//! and the person is still signed in. A scratch Capsule, so the keys are in
//! memory and nothing reaches the computer's key store.

#![cfg(unix)]

// It needs an engine and a bundle, and no chats.
#[allow(dead_code)]
mod whole_engine;

use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use email_login_test::{serve, TestLogin, MAILBOX};
use isonomic_proto::account::{AccountKind, ChangeKind, EmailOutcome, OneTimeCode};
use whole_engine::{Engine, WAIT};

const ANA: &str = "ana@home.test";

fn main() {
    whole_engine::main(
        "an_email_code_signs_in_and_a_restart_keeps_it",
        an_email_code_signs_in_and_a_restart_keeps_it(),
    );
}

/// Start the stand-in on `folder`; its port.
fn sign_in_service(folder: &Path) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut login = TestLogin::open(folder, now.as_secs()).unwrap();
    std::thread::spawn(move || serve(listener, &mut login, &mut std::io::sink()));
    port.to_string()
}

/// The newest code in the mailbox.
fn code(folder: &Path) -> OneTimeCode {
    let mail = std::fs::read_to_string(folder.join(MAILBOX)).unwrap();
    let mut lines = mail.lines().rev();
    let code = lines.find_map(|l| l.strip_prefix("Your sign-in code is "));
    OneTimeCode::new(code.unwrap())
}

async fn an_email_code_signs_in_and_a_restart_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let (root, mailbox) = (dir.path(), dir.path().join("sign-in"));
    whole_engine::bundle(root);
    whole_engine::write_catalogue(root).await;
    let capsule = whole_engine::capsule(root);
    std::fs::create_dir(&capsule).unwrap();
    std::fs::write(
        capsule.join("capsule.json"),
        r#"{"format":1,"capsule_id":"0123456789abcdef0123456789abcdef","scratch":true}"#,
    )
    .unwrap();
    let port = sign_in_service(&mailbox);
    let env = [
        ("ISONOMIC_KEY_STORE", "memory"),
        ("ISONOMIC_TEST_SIGN_IN_PORT", port.as_str()),
    ];

    let (engine, shell) = Engine::start_with(root, &env).await;
    let account = shell.account();
    let local = account.get().await.unwrap();
    assert_eq!(local.kind, AccountKind::Local);
    let mut changes = account.changes();
    let sent = account.email_begin(ANA).await.unwrap();
    let found = account.email_verify(&sent.challenge, code(&mailbox)).await;
    assert_eq!(found.unwrap().outcome, EmailOutcome::New);
    let made = account.email_create(&sent.challenge).await.unwrap();
    assert_eq!(made.kind, AccountKind::Email);
    assert_eq!(made.address, local.address);
    let heard = changes.wait_for(|c| c.is_some());
    let heard = tokio::time::timeout(WAIT, heard).await;
    let heard = heard.expect("the change is sent").unwrap().clone().unwrap();
    assert_eq!(
        (heard.what, heard.account),
        (ChangeKind::SignedIn, made.clone())
    );
    engine.stop(&shell).await;

    let (engine, shell) = Engine::start_with(root, &env).await;
    let account = shell.account();
    assert_eq!(account.get().await.unwrap(), made);
    let methods = account.methods().await.unwrap();
    assert_eq!(methods.email.as_deref(), Some(ANA));
    engine.stop(&shell).await;
}
