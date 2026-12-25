// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! "Only this device", whole: the engine's own program, built to take the
//! stand-in sign-in service, a remote provider scripted on loopback, the
//! test catalogue's model on the stand-in model server, and the client the
//! window uses. The person turns the switch from Settings while a remote
//! reply is being written:
//!
//! - the reply ends as cancelled, the window hears `remote_state`, and a
//!   new remote reply is refused (`remote_disabled`) with nothing sent;
//! - the account's network side is refused too, and the sign-in service
//!   gets nothing, while the account reads as before (`anchor: paused`);
//! - local models answer, for the window and for an app's session;
//! - turned off for one step, the sign-in service is reached;
//! - after a restart it is still on, and nothing reaches the provider,
//!   not even a listing of its models;
//! - turned off again, the provider is reached.
//!
//! A scratch Capsule, so the keys are in memory: the provider's key is
//! given again after the restart.

#![cfg(unix)]

mod sign_in_service;
#[allow(dead_code)]
mod whole_engine;

use std::time::Duration;

use isonomic_client::{Client, ClientError};
use isonomic_proto::account::Anchor;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::models::{Message, StopReason, StreamRequest};
use isonomic_proto::providers::{AddProvider, EditProvider, ProviderFormat};
use isonomic_proto::ErrorCode;
use sign_in_service::sign_in_service;
use test_support::provider::{Answer, ScriptedProvider, CHAT_END, CHAT_MODELS, CHAT_START};
use whole_engine::{until_turn_end, Engine, WAIT};

const ANA: &str = "ana@home.test";
const REMOTE: &str = "example/small";
const CHAT: &str = "POST /v1/chat/completions";
const LISTING: &str = "GET /v1/models";

fn main() {
    whole_engine::main(
        "only_this_device_keeps_everything_on_this_computer",
        only_this_device_keeps_everything_on_this_computer(),
    );
}

fn hello(model: &str) -> StreamRequest {
    StreamRequest {
        model: Some(model.into()),
        messages: vec![Message::user("Say hello.")],
        ..Default::default()
    }
}

fn code(error: ClientError) -> ErrorCode {
    match error {
        ClientError::Engine(e) => e.code,
        other => panic!("not the engine's refusal: {other}"),
    }
}

/// A reply read to its end: its text and how it stopped.
async fn read(shell: &Client, model: &str) -> (String, Option<StopReason>) {
    let mut stream = shell.models().stream(hello(model)).await.unwrap();
    let (mut text, mut stop) = (String::new(), None);
    while let Some(chunk) = tokio::time::timeout(WAIT, stream.next()).await.unwrap() {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.text);
        stop = chunk.stop.or(stop);
    }
    (text, stop)
}

/// Wait until the window has heard that the switch is `on`.
async fn heard(shell: &Client, on: bool) {
    let mut state = shell.remote_state();
    let wait = state.wait_for(|s| *s == Some(on));
    tokio::time::timeout(WAIT, wait).await.unwrap().unwrap();
}

/// A turn of Chat's session on the local model, read to its end.
async fn local_turn(shell: &Client) -> String {
    let token = shell.grant(whole_engine::chat_manifest()).await.unwrap();
    let chat = shell.scoped(token);
    let agents = chat.agents();
    let session = agents.create("chat").await.unwrap();
    let mut stream = agents.subscribe(&session, 0).await.unwrap();
    agents.send_text(&session, "Say hello").await.unwrap();
    let (text, ended) = until_turn_end(&mut stream, async || {}).await;
    assert_eq!(ended["stop"], "done", "{ended}");
    text
}

async fn only_this_device_keeps_everything_on_this_computer() {
    let dir = tempfile::tempdir().unwrap();
    let (root, mailbox) = (dir.path(), dir.path().join("sign-in"));
    whole_engine::bundle(root);
    whole_engine::script(root, r#"{"reply":"Hello from here."}"#);
    whole_engine::write_catalogue(root).await;
    whole_engine::scratch(root);
    let port = sign_in_service(&mailbox);
    let env = [
        ("ISONOMIC_KEY_STORE", "memory"),
        ("ISONOMIC_TEST_SIGN_IN_PORT", port.as_str()),
    ];
    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, CHAT_MODELS);
    // The first reply starts and then waits, its connection open: only
    // the switch ends it. Every later one is whole.
    let whole = format!("{CHAT_START}{CHAT_END}");
    provider.script(
        "/v1/chat/completions",
        &[
            Answer::Quiet(CHAT_START.to_string()),
            Answer::Whole(200, whole),
        ],
    );

    let (engine, shell) = Engine::start_with(root, &env).await;
    whole_engine::install_model(&shell).await;
    let models = shell.models();
    let added = models
        .add_provider(AddProvider {
            name: "Example Models".into(),
            key: Some("example".into()),
            format: ProviderFormat::Chat,
            url: provider.url(),
            secret: ConnectionSecret::new("test-key-do-not-print"),
        })
        .await
        .unwrap();
    assert_eq!(added.id, "example");
    assert!(models.remote().await.unwrap());

    // A remote reply is being written when the person turns on "Only this
    // device" in Settings.
    let mut cut = models.stream(hello(REMOTE)).await.unwrap();
    let first = tokio::time::timeout(WAIT, cut.next()).await.unwrap();
    assert_eq!(first.unwrap().unwrap().text, "Hel");
    models.set_remote(false).await.unwrap();
    let mut stop = None;
    while let Some(chunk) = tokio::time::timeout(WAIT, cut.next()).await.unwrap() {
        stop = chunk.unwrap().stop.or(stop);
    }
    assert_eq!(stop, Some(StopReason::Cancelled));
    heard(&shell, false).await;
    assert!(!models.remote().await.unwrap());

    // Remote models stay listed, and are refused before anything is sent.
    let listed = models.list().await.unwrap();
    assert!(listed.iter().any(|m| m.id == REMOTE), "{listed:?}");
    let refused = models.stream(hello(REMOTE)).await.err().unwrap();
    assert_eq!(code(refused), ErrorCode::RemoteDisabled);
    assert_eq!(provider.seen(CHAT).len(), 1);
    // The cut reply was counted to the window, under no app.
    let usage = models.usage(None).await.unwrap();
    assert!(
        usage.iter().any(|u| u.model == REMOTE && u.app.is_none()),
        "{usage:?}"
    );

    // The account's network side is off too; reading it is not.
    let account = shell.account();
    let refused = account.email_begin(ANA).await.err().unwrap();
    assert_eq!(code(refused), ErrorCode::RemoteDisabled);
    assert!(!mailbox.join(email_login_test::MAILBOX).exists());
    let local = account.get().await.unwrap();
    assert_eq!(local.anchor, Anchor::Paused);

    // Local models answer, for the window and for an app.
    let (text, stop) = read(&shell, "tiny").await;
    assert_eq!(
        (text.as_str(), stop),
        ("Hello from here.", Some(StopReason::End))
    );
    assert_eq!(local_turn(&shell).await, "Hello from here.");

    // Turned off for one step, the sign-in service is reached; then on
    // again for the rest.
    models.set_remote(true).await.unwrap();
    heard(&shell, true).await;
    account.email_begin(ANA).await.unwrap();
    assert!(mailbox.join(email_login_test::MAILBOX).exists());
    models.set_remote(false).await.unwrap();
    heard(&shell, false).await;
    engine.stop(&shell).await;

    // After a restart it is still on, and the provider hears nothing.
    let listings = provider.seen(LISTING).len();
    let (engine, shell) = Engine::start_with(root, &env).await;
    let models = shell.models();
    assert!(!models.remote().await.unwrap());
    let refused = models.stream(hello(REMOTE)).await.err().unwrap();
    assert_eq!(code(refused), ErrorCode::RemoteDisabled);
    let (text, _) = read(&shell, "tiny").await;
    assert_eq!(text, "Hello from here.");
    let refused = shell.account().email_begin(ANA).await.err().unwrap();
    assert_eq!(code(refused), ErrorCode::RemoteDisabled);
    // Give a listing at start the time to have been sent, were it sent.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(provider.seen(LISTING).len(), listings);
    assert_eq!(provider.seen(CHAT).len(), 1);

    // Turned off again: the provider is reached.
    models.set_remote(true).await.unwrap();
    heard(&shell, true).await;
    let edit = EditProvider {
        id: "example".into(),
        name: None,
        url: None,
        secret: Some(ConnectionSecret::new("test-key-do-not-print")),
    };
    models.edit_provider(edit).await.unwrap();
    let mut stream = models
        .stream(StreamRequest {
            project: Some("trip".into()),
            ..hello(REMOTE)
        })
        .await
        .unwrap();
    let (mut text, mut stop) = (String::new(), None);
    while let Some(chunk) = tokio::time::timeout(WAIT, stream.next()).await.unwrap() {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.text);
        stop = chunk.stop.or(stop);
    }
    assert_eq!((text.as_str(), stop), ("Hello", Some(StopReason::End)));
    // Counted to the window, within the project the request named.
    let usage = models.usage(None).await.unwrap();
    let trip = usage.iter().find(|u| u.project.as_deref() == Some("trip"));
    assert_eq!(
        trip.map(|u| (u.app.as_deref(), u.replies)),
        Some((None, 1)),
        "{usage:?}"
    );
    engine.stop(&shell).await;
}
