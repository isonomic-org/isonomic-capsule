// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The settings store, over a registry in memory or in a temporary folder:
//! scopes apart, values kept over a restart, the limits, and what a
//! subscriber hears.

use std::sync::Arc;

use isonomic_proto::ErrorCode;
use registry::Store;
use serde_json::{json, Value};
use settings::{Change, Next, Scope, Setting, Settings, MAX_KEYS, MAX_VALUE_BYTES};

fn chat() -> Scope {
    Scope::App("com.isonomic.chat".into())
}

fn fresh() -> Settings {
    Settings::new(Store::in_memory().unwrap())
}

fn setting(key: &str, value: Value) -> Setting {
    let key = key.to_string();
    Setting { key, value }
}

fn changed(scope: Scope, key: &str, value: Option<Value>) -> Next {
    let key = key.to_string();
    Next::Change(Change { scope, key, value })
}

#[tokio::test]
async fn each_scope_keeps_its_own_values_in_key_order() {
    let settings = fresh();
    let window = Scope::Window;
    settings.set(&window, "b", json!(true)).await.unwrap();
    settings.set(&window, "a.x", json!({"n": 1})).await.unwrap();
    settings.set(&chat(), "b", json!("chat")).await.unwrap();

    let kept = settings.list(&window).await.unwrap();
    let expected = [setting("a.x", json!({"n": 1})), setting("b", json!(true))];
    assert_eq!(kept, expected);
    let chats = settings.get(&chat(), "b").await.unwrap();
    assert_eq!(chats, Some(json!("chat")));
    assert_eq!(settings.get(&chat(), "a.x").await.unwrap(), None);

    settings.remove(&window, "b").await.unwrap();
    assert_eq!(settings.get(&window, "b").await.unwrap(), None);
    assert!(settings.get(&chat(), "b").await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn values_outlive_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let open = || Settings::new(Store::open(&path).unwrap());
    let first = open();
    first.set(&chat(), "model", json!("small")).await.unwrap();
    drop(first);
    let kept = open().get(&chat(), "model").await.unwrap();
    assert_eq!(kept, Some(json!("small")));
}

#[tokio::test]
async fn malformed_keys_and_values_are_refused_and_nothing_is_kept() {
    let settings = fresh();
    let window = Scope::Window;
    let code = |r: Result<(), isonomic_proto::WireError>| r.unwrap_err().code;
    let upper = settings.set(&window, "Upper", json!(1)).await;
    assert_eq!(code(upper), ErrorCode::BadRequest);
    let null = settings.set(&window, "a", Value::Null).await;
    assert_eq!(code(null), ErrorCode::BadRequest);
    let big = Value::String("x".repeat(MAX_VALUE_BYTES));
    let big = settings.set(&window, "a", big).await;
    assert_eq!(code(big), ErrorCode::TooLarge);
    assert_eq!(
        code(settings.remove(&window, "").await),
        ErrorCode::BadRequest
    );
    // An app without an id would reach the window's own scope.
    let nobody = Scope::App(String::new());
    let nameless = settings.set(&nobody, "a", json!(1)).await;
    assert_eq!(code(nameless), ErrorCode::BadRequest);
    assert!(settings.list(&window).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_full_scope_takes_no_new_key_but_changes_the_ones_it_has() {
    let settings = fresh();
    for n in 0..MAX_KEYS {
        let key = format!("k{n}");
        settings.set(&chat(), &key, json!(n)).await.unwrap();
    }
    let more = settings.set(&chat(), "more", json!(1)).await;
    assert_eq!(more.unwrap_err().code, ErrorCode::TooLarge);
    settings.set(&chat(), "k0", json!("new")).await.unwrap();
    settings.set(&Scope::Window, "a", json!(1)).await.unwrap();
    settings.remove(&chat(), "k1").await.unwrap();
    settings.set(&chat(), "more", json!(1)).await.unwrap();
}

#[tokio::test]
async fn a_subscriber_gets_the_scope_then_only_its_real_changes() {
    let settings = fresh();
    settings.set(&chat(), "a", json!(1)).await.unwrap();
    let (now, mut feed) = settings.subscribe(&chat()).await.unwrap();
    assert_eq!(now, [setting("a", json!(1))]);

    // The same value, a key that holds nothing, another scope: not told.
    settings.set(&chat(), "a", json!(1)).await.unwrap();
    settings.remove(&chat(), "nothing").await.unwrap();
    settings.set(&Scope::Window, "a", json!(9)).await.unwrap();
    // Refused: not told either.
    settings
        .set(&chat(), "b", Value::Null)
        .await
        .expect_err("null is refused");
    settings.set(&chat(), "a", json!(2)).await.unwrap();
    settings.remove(&chat(), "a").await.unwrap();

    let two = changed(chat(), "a", Some(json!(2)));
    assert_eq!(feed.next().await, two);
    assert_eq!(feed.next().await, changed(chat(), "a", None));
    drop(settings);
    assert_eq!(feed.next().await, Next::Closed);
}

#[tokio::test]
async fn a_subscriber_that_falls_behind_is_told_so() {
    let settings = fresh();
    let (_, mut feed) = settings.subscribe(&chat()).await.unwrap();
    for n in 0..300 {
        settings.set(&chat(), "n", json!(n)).await.unwrap();
    }
    assert!(matches!(feed.next().await, Next::Missed(_)));
}

/// Writers racing with subscribers: a snapshot and the changes after it
/// always add up to what is stored, so none is lost or told twice.
#[tokio::test(flavor = "multi_thread")]
async fn no_change_falls_between_the_snapshot_and_the_feed() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("registry.db")).unwrap();
    let settings = Arc::new(Settings::new(store));
    let writer = {
        let settings = Arc::clone(&settings);
        tokio::spawn(async move {
            for n in 0..100 {
                settings.set(&chat(), "n", json!(n)).await.unwrap();
            }
        })
    };
    for _ in 0..10 {
        let (now, mut feed) = settings.subscribe(&chat()).await.unwrap();
        let mut last = now.first().map_or(-1, |s| s.value.as_i64().unwrap());
        while last < 99 {
            let Next::Change(change) = feed.next().await else {
                panic!("the feed ended or fell behind");
            };
            let n = change.value.unwrap().as_i64().unwrap();
            assert_eq!(n, last + 1);
            last = n;
        }
    }
    writer.await.unwrap();
}
