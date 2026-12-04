// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The proposed `projects.*` methods and the project tools, without a host:
//! scoping, errors, and what the tools answer in and out of a project.

use std::sync::{Arc, Mutex};

use agents::SqliteSessionStore;
use capsule_core::ManualClock;
use harness_core::future::BoxFuture;
use harness_core::ToolOutcome;
use harness_core::{AppId, CallId, PresetRef, SessionClass, SessionId, Status, Value};
use harness_log::{SessionMeta, SessionStore};
use harness_tools::{ToolCtx, ToolOutput};
use isonomic_proto::ErrorCode;
use projects::wire::{handle, WireCaller};
use projects::{Author, Presets, ProjectChange, ProjectStore, Projects};
use serde_json::json;

fn chat() -> AppId {
    AppId::from("com.isonomic.chat")
}

fn projects() -> Arc<Projects> {
    Arc::new(Projects::new(
        ProjectStore::in_memory().unwrap(),
        Arc::new(ManualClock::at(100)),
    ))
}

#[tokio::test]
async fn methods_are_scoped_to_the_callers_app() {
    let p = projects();
    let me = WireCaller::App(chat());
    let made = handle(&p, &me, "projects.create", json!({"name": "Trip"}))
        .await
        .unwrap();
    let id = made["id"].as_str().unwrap();

    let other = WireCaller::App(AppId::from("com.example.other"));
    let get = json!({"project": id});
    let err = handle(&p, &other, "projects.get", get.clone())
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let named = json!({"name": "X", "app": "com.isonomic.chat"});
    let err = handle(&p, &other, "projects.create", named)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::CapabilityDenied);

    // The shell names the app, and must.
    let err = handle(&p, &WireCaller::Shell, "projects.list", json!({}))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    let listed = handle(
        &p,
        &WireCaller::Shell,
        "projects.list",
        json!({"app": "com.isonomic.chat"}),
    )
    .await
    .unwrap();
    assert_eq!(listed["projects"].as_array().unwrap().len(), 1);

    let note = json!({"project": id, "key": "budget", "text": "500 euros"});
    let put = handle(&p, &me, "projects.memory_put", note).await.unwrap();
    assert_eq!(put["by"], "person");
    let file = json!({"project": id, "name": "plan.md", "text": "Day 1"});
    handle(&p, &me, "projects.file_put", file).await.unwrap();
    let detail = handle(&p, &me, "projects.get", get.clone()).await.unwrap();
    assert_eq!(detail["project"]["revision"], 3);
    assert_eq!(detail["files"][0]["bytes"], 5);
    assert!(detail["files"][0].get("text").is_none());
    assert_eq!(detail["memory"][0]["text"], "500 euros");
    let one = json!({"project": id, "name": "plan.md"});
    let read = handle(&p, &me, "projects.file_get", one).await.unwrap();
    assert_eq!(read["text"], "Day 1");

    let update = json!({"project": id, "archived": true});
    let updated = handle(&p, &me, "projects.update", update).await.unwrap();
    assert_eq!(updated["archived"], true);
    handle(&p, &me, "projects.delete", get.clone())
        .await
        .unwrap();
    let err = handle(&p, &me, "projects.get", get).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn bad_calls_are_refused() {
    let p = projects();
    let me = WireCaller::App(chat());
    let err = handle(&p, &me, "projects.create", json!({"name": " "}))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    let big = json!({"name": "A", "instructions": "x".repeat(17 * 1024)});
    let err = handle(&p, &me, "projects.create", big).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::TooLarge);
    let err = handle(
        &p,
        &me,
        "projects.create",
        json!({"name": "A", "colour": 1}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    let err = handle(&p, &me, "projects.rename", json!({}))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::UnknownMethod);
    let err = handle(
        &p,
        &me,
        "projects.memory_put",
        json!({"project": "project-9"}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
}

/// Presets as the host keeps them: versions per (app, id).
#[derive(Default)]
struct Recorded(Mutex<Vec<(AppId, u32, String)>>);

impl Presets for Recorded {
    fn version(&self, app: &AppId, id: &str) -> BoxFuture<'_, Option<u32>> {
        let found = self.0.lock().unwrap().iter().rev().find_map(|(a, v, t)| {
            (a == app && t.contains(&format!("id = \"{id}\""))).then_some(*v)
        });
        Box::pin(async move { found })
    }

    fn put(&self, app: &AppId, toml: String) -> BoxFuture<'_, Result<(), String>> {
        let parsed = harness_preset::parse(&toml).preset.unwrap();
        let version = parsed.reference.version;
        self.0.lock().unwrap().push((app.clone(), version, toml));
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn every_change_is_stored_then_registered_then_published() {
    let p = projects();
    let early = p.create(&chat(), "Before", "").await.unwrap();
    let host = Arc::new(Recorded::default());
    p.attach(host.clone()).await.unwrap();
    // Registered at attach, with its revision as the version.
    assert_eq!(host.0.lock().unwrap()[0].1, early.revision);
    // Attaching again registers nothing new.
    p.attach(host.clone()).await.unwrap();
    assert_eq!(host.0.lock().unwrap().len(), 1);

    let heard = Arc::new(Mutex::new(Vec::new()));
    let (h, recorded) = (Arc::clone(&heard), Arc::clone(&host));
    p.listen(move |change| {
        // By the time a listener hears of a change, the host has it.
        if let ProjectChange::Changed(project) = change {
            let has = recorded
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|(_, v, _)| *v == project.revision);
            h.lock().unwrap().push((project.revision, has));
        }
    });
    p.put_note(&chat(), &early.id, "k", "v", Author::Person)
        .await
        .unwrap();
    assert_eq!(*heard.lock().unwrap(), [(2, true)]);
    let versions: Vec<u32> = host.0.lock().unwrap().iter().map(|(_, v, _)| *v).collect();
    assert_eq!(versions, [1, 2]);
}

fn meta(id: &str, app: &AppId, preset: &str) -> SessionMeta {
    SessionMeta {
        id: SessionId::from(id),
        app: app.clone(),
        class: SessionClass::Interactive,
        preset: PresetRef {
            id: preset.into(),
            version: 1,
        },
        title: None,
        status: Status::Active,
        archived: false,
        forked_from: None,
        created_at: 0,
        updated_at: 0,
        model: None,
    }
}

fn cx(session: &str, app: &AppId) -> ToolCtx {
    ToolCtx {
        session: SessionId::from(session),
        app: app.clone(),
        call: CallId::from("c1"),
        now: 0,
        child: None,
    }
}

fn text(out: ToolOutput) -> (ToolOutcome, String) {
    let ToolOutput::Done(done) = out else {
        panic!("the tool asked the person");
    };
    (done.outcome, serde_json::to_string(&done.content).unwrap())
}

#[tokio::test]
async fn the_tools_serve_only_the_sessions_own_project() {
    let p = projects();
    let mine = p.create(&chat(), "Mine", "").await.unwrap();
    let other_app = AppId::from("com.example.other");
    let theirs = p.create(&other_app, "Theirs", "").await.unwrap();
    p.put_note(&other_app, &theirs.id, "secret", "theirs", Author::Person)
        .await
        .unwrap();
    p.put_file(&chat(), &mine.id, "a.txt", "Alpha")
        .await
        .unwrap();
    let sessions = Arc::new(SqliteSessionStore::in_memory().unwrap());
    for m in [
        meta("s-in", &chat(), &mine.id),
        meta("s-plain", &chat(), "chat"),
        // A session of Chat naming another app's project finds nothing.
        meta("s-stray", &chat(), &theirs.id),
    ] {
        sessions.put_meta(&m).await.unwrap();
    }
    let tools = projects::tools::project_tools(Arc::clone(&p), sessions);
    let tool = |name: &str| {
        tools
            .iter()
            .find(|t| t.spec().name == name)
            .unwrap()
            .clone()
    };
    assert!(tool("memory_read").offered(&chat()));
    assert!(!tool("memory_read").offered(&AppId::from("com.example.none")));

    let write = Value::object([
        ("key", Value::from("diet")),
        ("text", Value::from("Vegetarian")),
    ]);
    let (outcome, _) = text(
        tool("memory_write")
            .call(&write, &cx("s-in", &chat()))
            .await,
    );
    assert_eq!(outcome, ToolOutcome::Ok);
    let (_, read) = text(
        tool("memory_read")
            .call(&Value::Null, &cx("s-in", &chat()))
            .await,
    );
    assert!(
        read.contains("Vegetarian") && read.contains("model"),
        "{read}"
    );
    let name = Value::object([("name", Value::from("a.txt"))]);
    let (_, file) = text(tool("project_file").call(&name, &cx("s-in", &chat())).await);
    assert!(file.contains("Alpha"));

    let (outcome, plain) = text(
        tool("memory_read")
            .call(&Value::Null, &cx("s-plain", &chat()))
            .await,
    );
    assert_eq!(outcome, ToolOutcome::Error);
    assert!(plain.contains("not part of a project"), "{plain}");
    let (outcome, stray) = text(
        tool("memory_read")
            .call(&Value::Null, &cx("s-stray", &chat()))
            .await,
    );
    assert_eq!(outcome, ToolOutcome::Error);
    assert!(!stray.contains("theirs"), "{stray}");

    let bad = Value::object([
        ("key", Value::from("Not A Key")),
        ("text", Value::from("x")),
    ]);
    let (outcome, _) = text(tool("memory_write").call(&bad, &cx("s-in", &chat())).await);
    assert_eq!(outcome, ToolOutcome::Error);
    let forget = Value::object([("key", Value::from("diet"))]);
    let (outcome, _) = text(
        tool("memory_forget")
            .call(&forget, &cx("s-in", &chat()))
            .await,
    );
    assert_eq!(outcome, ToolOutcome::Ok);
    assert!(p.store().memory(&chat(), &mine.id).unwrap().is_empty());
}
