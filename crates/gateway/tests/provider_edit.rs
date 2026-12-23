// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Changing a connected provider in place, against scripted providers on
//! loopback: a new address or key is tried before it is kept, a refused
//! edit changes nothing, a name alone calls nobody, and an edit that
//! cannot be saved puts the old key back.

use std::path::Path;
use std::sync::Arc;

use gateway::providers::{ProviderEdit, Providers};
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::providers::{AddProvider, ProviderFormat, ProviderState};
use isonomic_proto::ErrorCode;
use test_support::provider::{ScriptedProvider, CHAT_MODELS};
use vault::{MemoryVault, Vault};

const KEY: &str = "test-key-51c0-do-not-print";
const NEW_KEY: &str = "test-key-e9f4-also-not";
const HANDLE: &str = "provider:example";
const LIST: &str = "GET /v1/models";

async fn connected(dir: &Path, provider: &ScriptedProvider) -> (Providers, Arc<MemoryVault>) {
    provider.route("/v1/models", 200, CHAT_MODELS);
    let vault = Arc::new(MemoryVault::default());
    let providers = Providers::open(dir, vault.clone()).unwrap();
    let add = AddProvider {
        name: "Example Models".into(),
        key: Some("example".into()),
        format: ProviderFormat::Chat,
        url: provider.url(),
        secret: ConnectionSecret::new(KEY),
    };
    providers.add(add).await.unwrap();
    (providers, vault)
}

fn nothing() -> ProviderEdit {
    ProviderEdit {
        id: "example".into(),
        name: None,
        url: None,
        secret: None,
    }
}

fn key(vault: &MemoryVault) -> String {
    String::from_utf8(vault.get(HANDLE).unwrap().unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_address_and_key_are_tried_together_then_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (ScriptedProvider::start(), ScriptedProvider::start());
    let (providers, vault) = connected(dir.path(), &old).await;
    new.route("/v1/models", 200, CHAT_MODELS);
    let edit = ProviderEdit {
        name: Some(" Work ".into()),
        url: Some(new.url()),
        secret: Some(ConnectionSecret::new(NEW_KEY)),
        ..nothing()
    };
    assert!(!format!("{edit:?}").contains(NEW_KEY));

    let changed = providers.edit(edit).await.unwrap();
    assert_eq!(
        (changed.id.as_str(), changed.name.as_str()),
        ("example", "Work")
    );
    assert_eq!(changed.key.as_deref(), Some("example"));
    assert_eq!(
        (changed.url.clone(), changed.state),
        (new.url(), ProviderState::Ready)
    );
    assert_eq!(key(&vault), NEW_KEY);
    let asked = new.seen(LIST);
    assert!(asked[0].headers.contains(&format!("bearer {NEW_KEY}")));
    assert_eq!(old.seen(LIST).len(), 1, "only when it was connected");
    let saved = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(!saved.contains(NEW_KEY), "{saved}");
    let again = Providers::open(dir.path(), vault).unwrap();
    assert_eq!(again.list(), [changed]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_address_alone_is_tried_with_the_kept_key() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (ScriptedProvider::start(), ScriptedProvider::start());
    let (providers, vault) = connected(dir.path(), &old).await;
    new.route("/v1/models", 200, CHAT_MODELS);
    let edit = ProviderEdit {
        url: Some(new.url()),
        ..nothing()
    };
    providers.edit(edit).await.unwrap();
    let asked = new.seen(LIST);
    assert!(asked[0].headers.contains(&format!("bearer {KEY}")));
    assert_eq!(key(&vault), KEY);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_alone_calls_nobody() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let (providers, _) = connected(dir.path(), &provider).await;
    let edit = ProviderEdit {
        name: Some("Work".into()),
        ..nothing()
    };
    let changed = providers.edit(edit).await.unwrap();
    assert_eq!(
        (changed.name.as_str(), changed.url),
        ("Work", provider.url())
    );
    assert_eq!(provider.seen(LIST).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_edit_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let (providers, vault) = connected(dir.path(), &provider).await;
    let before = providers.list();
    // The provider turns the new key down.
    provider.route("/v1/models", 401, "{}");
    let secret = |s: &str| Some(ConnectionSecret::new(s));
    let name = || Some("Other".to_string());
    let clear = Some("http://models.example.com/v1".to_string());
    let edits = [
        (
            ErrorCode::BadRequest,
            ProviderEdit {
                name: Some(" ".into()),
                ..nothing()
            },
        ),
        (
            ErrorCode::ProviderRefused,
            ProviderEdit {
                name: name(),
                url: clear,
                ..nothing()
            },
        ),
        (
            ErrorCode::ProviderRefused,
            ProviderEdit {
                name: name(),
                secret: secret(" "),
                ..nothing()
            },
        ),
        (
            ErrorCode::ProviderRefused,
            ProviderEdit {
                name: name(),
                secret: secret(NEW_KEY),
                ..nothing()
            },
        ),
        (
            ErrorCode::ProviderNotFound,
            ProviderEdit {
                id: "nobody".into(),
                ..nothing()
            },
        ),
    ];
    for (code, edit) in edits {
        let error = providers.edit(edit).await.unwrap_err();
        assert_eq!(error.code, code, "{error:?}");
        assert!(!error.message.contains(NEW_KEY), "{error:?}");
        assert!(!error.message.contains("models.example.com"), "{error:?}");
    }
    assert_eq!(providers.list(), before);
    assert_eq!(key(&vault), KEY);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_that_cannot_be_saved_puts_the_old_key_back() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::start();
    let (providers, vault) = connected(dir.path(), &provider).await;
    let before = providers.list();
    // In the way of every save.
    std::fs::create_dir(dir.path().join("providers.json.tmp")).unwrap();
    let edit = ProviderEdit {
        name: Some("Work".into()),
        secret: Some(ConnectionSecret::new(NEW_KEY)),
        ..nothing()
    };
    let error = providers.edit(edit).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(providers.list(), before);
    assert_eq!(key(&vault), KEY);
}
