// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An automation's agent run, carried out by the engine's own agents host
//! as the automation's app: its session is the app's, titled with the
//! automation's name, its instructions are the session's message, and the
//! agent's reply is the run's result. A run for an app that is not set up
//! fails without a session; a model the app may not use is refused as a
//! session of its own would be.

mod support;

use std::sync::Arc;

use automations::{
    AgentRun, AgentStep, Automations, Limits, MissedRuns, Owners, Spec, Status, Trigger,
};
use capsule_core::{CapsulePaths, ManualClock};
use isonomic_client::SessionUpdate;
use isonomic_inference_testkit::FakeModelServer;
use isonomic_proto::agents::schema::{Block, Event};
use isonomic_proto::Manifest;
use support::*;
use test_support::bound;

const CHAT: &str = "com.isonomic.chat";

/// Chat is the only app set up.
struct OnlyChat;

impl Owners for OnlyChat {
    fn manifest(&self, app: &str) -> Option<Manifest> {
        (app == CHAT).then(chat_manifest)
    }
}

fn spec(model: Option<&str>) -> Spec {
    Spec {
        name: "Morning summary".into(),
        trigger: Trigger::Manual,
        missed: MissedRuns::Latest,
        step: AgentRun {
            preset: "chat".into(),
            model: model.map(str::to_string),
            instructions: "Say hello ({{cause}} run)".into(),
            wall_clock_secs: 600,
        },
    }
}

async fn service(root: &std::path::Path, port: u16) -> (Automations, isonomic_client::AppClient) {
    let (shell, host, _gateway) = engine_and_gateway(root, port, None).await;
    let chat = shell.scoped(shell.grant(chat_manifest()).await.unwrap());
    let store = registry::Store::open(&CapsulePaths::new(root).registry_db()).unwrap();
    let clock = Arc::new(ManualClock::at(1_781_000_000));
    let step = Arc::new(AgentStep::new(host, Arc::new(OnlyChat)));
    let service = Automations::open(store, clock, step, Limits::default())
        .await
        .unwrap();
    (service, chat)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_is_a_session_of_its_app_and_the_reply_is_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let (service, chat) = service(dir.path(), server.port()).await;
    let made = service.create(CHAT, spec(None)).await.unwrap();

    let n = service.run_now(CHAT, &made.id).await.unwrap();
    bound::within("the run", service.settled()).await;

    let run = service.run(CHAT, n).await.unwrap();
    assert_eq!(run.status, Status::Succeeded, "{run:?}");
    let result = run.result.clone().expect("the reply is kept");
    assert!(result.contains("Hello world"), "{result}");
    assert!(run.input_tokens.is_some() && run.output_tokens.is_some());
    let session = run.session.clone().expect("the session is kept");

    // The session is Chat's own, named after the automation, and its
    // message is the instructions with this run's inputs filled in.
    let session = isonomic_proto::agents::SessionId::from(session.as_str());
    let snapshot = chat.agents().open(&session).await.unwrap();
    assert_eq!(snapshot.summary.title.as_deref(), Some("Morning summary"));
    let mut stream = chat.agents().subscribe(&session, 0).await.unwrap();
    let mut said = Vec::new();
    bound::within("the session's log", async {
        while let Some(update) = stream.next().await {
            let SessionUpdate::Event(logged) = update else {
                continue;
            };
            match &logged.event {
                Event::User(user) => said.extend(user.content.iter().filter_map(|b| match b {
                    Block::Text { text } => Some(text.clone()),
                    _ => None,
                })),
                Event::TurnEnd(_) => return,
                _ => {}
            }
        }
    })
    .await;
    assert_eq!(said, ["Say hello (manual run)"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_for_an_app_not_set_up_or_a_model_it_may_not_use_fails_with_why() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let (service, _chat) = service(dir.path(), server.port()).await;

    let notes = service
        .create("com.isonomic.notes", spec(None))
        .await
        .unwrap();
    let n = service
        .run_now("com.isonomic.notes", &notes.id)
        .await
        .unwrap();
    bound::within("the run", service.settled()).await;
    let run = service.run("com.isonomic.notes", n).await.unwrap();
    assert_eq!(run.status, Status::Failed, "{run:?}");
    assert_eq!(run.reason.as_deref(), Some("its app is no longer set up"));
    assert_eq!(run.session, None);

    // Chat's manifest names no remote model, so a session of it may not
    // run one; the run is refused as the session would be.
    let remote = service
        .create(CHAT, spec(Some("remote:somewhere/model")))
        .await
        .unwrap();
    let n = service.run_now(CHAT, &remote.id).await.unwrap();
    bound::within("the run", service.settled()).await;
    let run = service.run(CHAT, n).await.unwrap();
    assert_eq!(run.status, Status::Failed, "{run:?}");
    let reason = run.reason.unwrap_or_default();
    assert!(reason.starts_with("its session was refused"), "{reason}");
    assert_eq!(run.session, None);
    assert!(
        server.requests_to("POST /v1/chat/completions").is_empty(),
        "no model was asked"
    );
}
