// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Providers' keys by handle, against a scripted provider on loopback:
//!
//! - adding a provider keeps its key in the vault and only its handle in
//!   the providers file;
//! - every request, and a test of the provider, reads the key by that
//!   handle at the time;
//! - removing a provider deletes its key; a key the vault will not delete
//!   is kept as an orphaned handle, its id is not given out again, and it
//!   is deleted once the vault lets it;
//! - a refused change names the field and the rule, never what was typed;
//! - an edited file cannot point a provider at another secret, nor get a
//!   kept provider's key deleted as orphaned;
//! - a record from before handles finds its key under its id.

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures_util::StreamExt;
use gateway::provider_keys::KeyHandle;
use gateway::providers::Providers;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::providers::{AddProvider, ProviderFormat, ProviderState};
use isonomic_proto::ErrorCode;
use test_support::provider::{ScriptedProvider, CHAT_END, CHAT_MODELS, CHAT_START};
use vault::{MemoryVault, Vault};

const KEY: &str = "test-key-3d91-do-not-print";
const NEW_KEY: &str = "test-key-77a0-also-not";
const HANDLE: &str = "provider:example";

/// A vault in memory that can be told to refuse deletes.
#[derive(Default)]
struct Stubborn {
    inner: MemoryVault,
    refuse: AtomicBool,
}

impl Vault for Stubborn {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.inner.get(name)
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
        self.inner.set(name, value)
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        match self.refuse.load(Ordering::SeqCst) {
            true => Err("the key store refused".into()),
            false => self.inner.delete(name),
        }
    }
}

fn add(provider: &ScriptedProvider, url: Option<&str>, key: &str) -> AddProvider {
    AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format: ProviderFormat::Chat,
        url: url.map_or_else(|| provider.url(), str::to_string),
        secret: ConnectionSecret::new(key),
    }
}

fn file(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("providers.json")).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_file_keeps_the_handle_and_each_request_reads_the_key_by_it() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, CHAT_MODELS);
    provider.route(
        "/v1/chat/completions",
        200,
        &format!("{CHAT_START}{CHAT_END}"),
    );
    let vault = Arc::new(MemoryVault::default());
    let providers = Providers::open(dir.path(), vault.clone()).unwrap();

    let added = providers.add(add(&provider, None, KEY)).await.unwrap();
    assert_eq!(added.id, "example");
    assert_eq!(vault.get(HANDLE).unwrap().unwrap(), KEY.as_bytes());
    let saved = file(dir.path());
    assert!(
        saved.contains(&format!(r#""secret": "{HANDLE}""#)),
        "{saved}"
    );
    assert!(!saved.contains(KEY), "{saved}");
    assert!(!format!("{:?}", providers.list()).contains(KEY));

    // The key is read when the request is made: a new key under the same
    // handle is the one the next chat sends.
    vault.set(HANDLE, NEW_KEY.as_bytes()).unwrap();
    // No local model is asked: the port is never used.
    let gateway = support::local_gateway(dir.path(), 9).with_providers(Arc::new(providers));
    let (_, mut stream) = gateway
        .chat(
            isonomic_proto::auth::Caller::Shell,
            isonomic_proto::models::StreamRequest {
                project: None,
                model: Some("example/small".into()),
                messages: vec![isonomic_proto::models::Message::user("Hi.")],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    while let Some(chunk) = stream.next().await {
        chunk.unwrap();
    }
    let chat = provider.seen("POST /v1/chat/completions");
    assert!(
        chat[0].headers.contains(&format!("bearer {NEW_KEY}")),
        "{:?}",
        chat[0].headers
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_reads_the_key_by_its_handle() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, CHAT_MODELS);
    let vault = Arc::new(MemoryVault::default());
    let providers = Providers::open(dir.path(), vault.clone()).unwrap();
    providers.add(add(&provider, None, KEY)).await.unwrap();

    vault.delete(HANDLE).unwrap();
    let tested = providers.test("example").await.unwrap();
    assert_eq!(tested.state, ProviderState::Failed);
    assert_eq!(provider.seen("GET /v1/models").len(), 1, "no key, no call");

    vault.set(HANDLE, NEW_KEY.as_bytes()).unwrap();
    let tested = providers.test("example").await.unwrap();
    assert_eq!(
        (tested.state, tested.error, tested.models),
        (ProviderState::Ready, None, 2)
    );
    let listed = provider.seen("GET /v1/models");
    assert!(listed[1].headers.contains(&format!("bearer {NEW_KEY}")));

    let unknown = providers.test("nobody").await.unwrap_err();
    assert_eq!(unknown.code, ErrorCode::ProviderNotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_deletes_the_key_and_a_refused_delete_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, CHAT_MODELS);
    let vault = Arc::new(Stubborn::default());
    let providers = Providers::open(dir.path(), vault.clone()).unwrap();

    providers.add(add(&provider, None, KEY)).await.unwrap();
    providers.remove("example").unwrap();
    assert!(vault.get(HANDLE).unwrap().is_none());
    assert!(providers.orphaned().is_empty());

    providers.add(add(&provider, None, KEY)).await.unwrap();
    vault.refuse.store(true, Ordering::SeqCst);
    providers.remove("example").unwrap();
    assert!(vault.get(HANDLE).unwrap().is_some());
    assert_eq!(providers.orphaned(), [KeyHandle::of("example")]);
    assert!(file(dir.path()).contains(HANDLE));

    // While its old key is still to delete, the id is not given out.
    let again = providers.add(add(&provider, None, NEW_KEY)).await.unwrap();
    assert_eq!(again.id, "example-2");
    assert_eq!(vault.get(HANDLE).unwrap().unwrap(), KEY.as_bytes());

    // After a restart, once the vault lets it, the old key goes.
    vault.refuse.store(false, Ordering::SeqCst);
    drop(providers);
    let providers = Providers::open(dir.path(), vault.clone()).unwrap();
    assert_eq!(providers.orphaned(), [KeyHandle::of("example")]);
    providers.refresh().await;
    assert!(providers.orphaned().is_empty());
    assert!(vault.get(HANDLE).unwrap().is_none());
    assert!(vault.get("provider:example-2").unwrap().is_some());
    assert!(!file(dir.path()).contains(r#""orphaned""#));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_change_names_the_field_and_the_rule_only() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let vault = Arc::new(MemoryVault::default());
    let providers = Providers::open(dir.path(), vault.clone()).unwrap();

    let signed = format!("https://user:{KEY}@models.example.com/v1");
    let error = providers
        .add(add(&provider, Some(&signed), KEY))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ProviderRefused);
    assert!(error.message.starts_with("url "), "{}", error.message);
    assert!(!error.message.contains(KEY) && !error.message.contains("example.com"));

    let error = providers.add(add(&provider, None, "  ")).await.unwrap_err();
    assert_eq!(error.message, "secret must not be empty");
    let mut nameless = add(&provider, None, KEY);
    nameless.name = " ".into();
    let error = providers.add(nameless).await.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (ErrorCode::BadRequest, "name must not be empty")
    );
    let mut newer = add(&provider, None, KEY);
    newer.format = ProviderFormat::Unrecognized;
    let error = providers.add(newer).await.unwrap_err();
    assert_eq!(error.message, "format must be chat or messages");
    assert!(provider.requests() == 0 && vault.get(HANDLE).unwrap().is_none());
}

#[test]
fn an_edited_file_cannot_point_a_provider_at_another_secret() {
    let dir = tempfile::tempdir().unwrap();
    let record = |id: &str, secret: &str| {
        format!(
            r#"{{"id":"{id}","name":"{id}","format":"chat","url":"https://models.example.com/v1","secret":"{secret}","models":[{{"id":"m","name":"m"}}]}}"#
        )
    };
    let records = [
        record("kept", "provider:kept"),
        record("other", "provider:kept"),
        record("token", "c1:token"),
    ];
    // An orphaned handle of another shape is never deleted either.
    let file = format!(
        r#"{{"version":1,"providers":[{}],"orphaned":["c1:token"]}}"#,
        records.join(",")
    );
    std::fs::write(dir.path().join("providers.json"), file).unwrap();
    let vault = Arc::new(MemoryVault::default());
    vault.set("c1:token", b"token").unwrap();

    let providers = Providers::open(dir.path(), vault.clone()).unwrap();
    let ids: Vec<_> = providers.list().into_iter().map(|p| p.id).collect();
    assert_eq!(ids, ["kept"]);
    assert!(providers.orphaned().is_empty());
    assert!(vault.get("c1:token").unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_orphaned_handle_a_kept_provider_uses_is_never_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let record = r#"{"id":"example","name":"example","format":"chat","url":"https://models.example.com/v1","secret":"provider:example","models":[{"id":"m","name":"m"}]}"#;
    let file = format!(r#"{{"version":1,"providers":[{record}],"orphaned":["{HANDLE}"]}}"#);
    std::fs::write(dir.path().join("providers.json"), file).unwrap();
    let vault = Arc::new(MemoryVault::default());
    vault.set(HANDLE, KEY.as_bytes()).unwrap();

    let providers = Providers::open(dir.path(), vault.clone()).unwrap();
    assert!(providers.orphaned().is_empty());
    providers.retry_orphans();
    assert_eq!(vault.get(HANDLE).unwrap().unwrap(), KEY.as_bytes());
    assert_eq!(providers.list().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_from_before_handles_finds_its_key_under_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    provider.route("/v1/models", 200, CHAT_MODELS);
    // No `secret`: the file as engines before handles wrote it.
    let record = format!(
        r#"{{"id":"example","name":"Example Models","format":"chat","url":"{}","models":[{{"id":"small","name":"small"}}]}}"#,
        provider.url()
    );
    let old = format!(r#"{{"version":1,"providers":[{record}]}}"#);
    std::fs::write(dir.path().join("providers.json"), old).unwrap();
    let vault = Arc::new(MemoryVault::default());
    vault.set(HANDLE, KEY.as_bytes()).unwrap();

    let providers = Providers::open(dir.path(), vault.clone()).unwrap();
    let tested = providers.test("example").await.unwrap();
    assert_eq!((tested.state, tested.error), (ProviderState::Ready, None));
    let listed = provider.seen("GET /v1/models");
    assert!(listed[0].headers.contains(&format!("bearer {KEY}")));
    // Saved again, it now names its handle.
    assert!(file(dir.path()).contains(&format!(r#""secret": "{HANDLE}""#)));
}
