// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which connections each owner's sessions reach through the harness's
//! connected-apps service, with the engine's rule (`Approved`) over the
//! approved apps in an in-memory registry. Three stand-in local servers
//! (keys `notes` and `mail`, and one without a key): an app whose
//! manifest names `notes` lists, sees the operations of and calls only
//! that one, and is answered as if the others did not exist; the shell
//! reaches all three; an app never approved reaches nothing; a new
//! approval counts from the next call. A server with resources adds the
//! read-only `resources/list` and `resources/read` operations, which run
//! through `call`. The stand-ins read stdin and answer on stdout only.
//! Hermetic: no network, no timers deciding anything.

use std::sync::Arc;

use broker::{Apps, TokenKey};
use connections::access::Approved;
use connections::service::Service;
use connections::{Connections, NewConnection, Options, Server, State};
use harness_core::{AppId, Value};
use harness_toolkit::services::Connections as _;
use isonomic_proto::manifest::ConnectionAccess;
use isonomic_proto::{Capabilities, Manifest};
use registry::GrantStore;
use test_support::bound::within;
use tokio::sync::broadcast::error::RecvError;
use vault::MemoryVault;

/// `$1`: the capabilities it answers `initialize` with; `$2`: its one
/// tool, which only reads.
const SERVER: &str = r##"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":%s,"serverInfo":{"name":"stand-in","version":"1"}}}\n' "$id" "$1" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"%s","description":"Look.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]}}\n' "$id" "$2" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s ran"}]}}\n' "$id" "$2" ;;
    *'"method":"resources/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resources":[{"uri":"note://plans","name":"Plans","mimeType":"text/plain"}]}}\n' "$id" ;;
    *'"method":"resources/read"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"contents":[{"uri":"note://plans","text":"Lunch on Friday"}]}}\n' "$id" ;;
  esac
done
"##;

const READER: &str = "com.isonomic.reader";

struct Setup {
    _dir: tempfile::TempDir,
    list: Arc<Connections>,
    apps: Arc<Apps>,
    service: Service,
    notes: String,
    mail: String,
    custom: String,
}

async fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("stand-in.sh");
    test_support::write_executable(&script, SERVER);
    let script = script.to_string_lossy().into_owned();
    let options = Options {
        child_env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        ..Options::default()
    };
    let list = Connections::open(dir.path(), Arc::new(MemoryVault::default()), options).unwrap();
    let mut changes = list.subscribe();
    let add = |name: &str, key: Option<&str>, capabilities: &str, tool: &str| {
        let args = vec![script.clone(), capabilities.into(), tool.into()];
        list.add(NewConnection {
            name: name.into(),
            key: key.map(str::to_string),
            server: Server::Local {
                command: "/bin/sh".into(),
                args,
            },
            token: None,
        })
        .unwrap()
        .id
    };
    let notes = add(
        "Notes",
        Some("notes"),
        r#"{"tools":{},"resources":{}}"#,
        "find_notes",
    );
    let mail = add("Mail", Some("mail"), r#"{"tools":{}}"#, "find_mail");
    let custom = add("Custom", None, r#"{"tools":{}}"#, "find_custom");
    // Woken by the list's own changes: subscribed before the first add,
    // so no change is missed.
    within("the three connections to be ready", async {
        while !list.list().iter().all(|c| c.state == State::Ready) {
            if let Err(RecvError::Closed) = changes.recv().await {
                panic!("the list stopped sending changes");
            }
        }
    })
    .await;
    let apps = Arc::new(Apps::new(
        GrantStore::in_memory().unwrap(),
        TokenKey::fixed([6; 32]),
    ));
    let service = Service::new(Arc::clone(&list), Arc::new(Approved(Arc::clone(&apps))));
    Setup {
        _dir: dir,
        list,
        apps,
        service,
        notes,
        mail,
        custom,
    }
}

fn manifest(providers: &[&str]) -> Manifest {
    Manifest {
        id: READER.into(),
        name: "Reader".into(),
        version: "0.1.0".into(),
        icon: "book".into(),
        capabilities: Capabilities {
            connections: providers
                .iter()
                .map(|p| ConnectionAccess {
                    provider: p.to_string(),
                })
                .collect(),
            ..Default::default()
        },
        schemas: vec![],
    }
}

impl Setup {
    async fn listed(&self, owner: &str) -> Vec<(String, Vec<String>)> {
        let mut listed: Vec<_> = self
            .service
            .list(&AppId::from(owner))
            .await
            .into_iter()
            .map(|c| (c.handle, c.operations))
            .collect();
        listed.sort();
        listed
    }

    async fn operations(&self, owner: &str, handle: &str) -> Vec<(String, bool)> {
        let operations = self.service.operations(&AppId::from(owner), handle).await;
        operations
            .into_iter()
            .map(|o| (o.name, o.reads_only))
            .collect()
    }

    async fn call(&self, owner: &str, handle: &str, operation: &str, input: Value) -> Value {
        let owner = AppId::from(owner);
        let called = self.service.call(&owner, handle, operation, input).await;
        called.unwrap_or_else(|e| panic!("{operation} on {handle}: {e:?}"))
    }

    /// The call is answered as if `handle` did not exist.
    async fn denied(&self, owner: &str, handle: &str, operation: &str) {
        let owner_id = AppId::from(owner);
        let called = self
            .service
            .call(&owner_id, handle, operation, Value::Null)
            .await;
        let error = called.expect_err("denied");
        assert_eq!(error.code, "connection.denied", "{owner} on {handle}");
        assert_eq!(error.message, format!("There is no connection {handle}."));
        assert!(self.operations(owner, handle).await.is_empty());
    }
}

fn text(s: &str) -> Value {
    Value::from(s)
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_reaches_only_the_connections_its_manifest_names() {
    let s = setup().await;
    s.apps.grant(&manifest(&["notes"])).unwrap();
    let reader = AppId::from(READER);

    assert!(s.service.offered(&reader));
    let resources = ["resources/list".to_string(), "resources/read".into()];
    let mut notes_operations = vec!["find_notes".to_string()];
    notes_operations.extend(resources.clone());
    assert_eq!(
        s.listed(READER).await,
        [(s.notes.clone(), notes_operations)]
    );
    let label = s.service.list(&reader).await.pop().unwrap().label;
    assert_eq!(label, "Notes");
    assert_eq!(
        s.operations(READER, &s.notes).await,
        [
            ("find_notes".to_string(), true),
            ("resources/list".to_string(), true),
            ("resources/read".to_string(), true)
        ]
    );
    let out = s.call(READER, &s.notes, "find_notes", Value::Null).await;
    assert_eq!(out, text("find_notes ran"));

    // The others are answered as if there were none, like an id that is
    // no connection at all.
    s.denied(READER, &s.mail, "find_mail").await;
    s.denied(READER, &s.custom, "find_custom").await;
    s.denied(READER, &s.mail, "resources/list").await;
    s.denied(READER, "conn-none", "find_notes").await;

    // The shell reaches all three, the one without a key too.
    let shell: Vec<String> = s.listed("shell").await.into_iter().map(|c| c.0).collect();
    let all = sorted(vec![s.notes.clone(), s.mail.clone(), s.custom.clone()]);
    assert_eq!(shell, all);
    assert!(s.service.offered(&AppId::from("shell")));
    let out = s.call("shell", &s.custom, "find_custom", Value::Null).await;
    assert_eq!(out, text("find_custom ran"));
    assert_eq!(
        s.operations("shell", &s.mail).await,
        [("find_mail".to_string(), true)]
    );

    // An app never approved reaches nothing.
    let stranger = "com.isonomic.stranger";
    assert!(!s.service.offered(&AppId::from(stranger)));
    assert!(s.listed(stranger).await.is_empty());
    for handle in [&s.notes, &s.mail, &s.custom] {
        s.denied(stranger, handle, "find_notes").await;
    }

    // A new approval that also names mail counts from the next call.
    s.apps.grant(&manifest(&["notes", "mail"])).unwrap();
    let reached: Vec<String> = s.listed(READER).await.into_iter().map(|c| c.0).collect();
    assert_eq!(reached, sorted(vec![s.notes.clone(), s.mail.clone()]));
    let out = s.call(READER, &s.mail, "find_mail", Value::Null).await;
    assert_eq!(out, text("find_mail ran"));
    s.denied(READER, &s.custom, "find_custom").await;

    // And one that names neither takes both away again.
    s.apps.grant(&manifest(&[])).unwrap();
    assert!(!s.service.offered(&reader));
    s.denied(READER, &s.notes, "find_notes").await;
    assert_eq!(s.list.list().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_servers_resources_are_read_through_call() {
    let s = setup().await;
    s.apps.grant(&manifest(&["notes"])).unwrap();

    let listed = s
        .call(READER, &s.notes, "resources/list", Value::Null)
        .await;
    let listed: serde_json::Value = serde_json::from_str(listed.as_str().unwrap()).unwrap();
    let first = &listed.as_array().unwrap()[0];
    assert_eq!(first["uri"], "note://plans");
    assert_eq!(first["name"], "Plans");

    let input = Value::object([("uri", text("note://plans"))]);
    let read = s.call(READER, &s.notes, "resources/read", input).await;
    assert_eq!(read, text("Lunch on Friday"));

    // Without an address, it says what is missing.
    let owner = AppId::from(READER);
    let called = s
        .service
        .call(&owner, &s.notes, "resources/read", Value::Null)
        .await;
    let error = called.expect_err("no uri");
    assert_eq!(error.message, "Name the resource to read by its uri.");
    assert_eq!(error.code, "connection.bad_input");

    // A server without resources has no such operations, and says so when
    // asked anyway.
    let mail = s.operations("shell", &s.mail).await;
    assert!(mail.iter().all(|(name, _)| !name.starts_with("resources/")));
    let shell = AppId::from("shell");
    let called = s
        .service
        .call(&shell, &s.mail, "resources/list", Value::Null)
        .await;
    assert_eq!(called.unwrap_err().message, "Mail offers no resources.");
}
