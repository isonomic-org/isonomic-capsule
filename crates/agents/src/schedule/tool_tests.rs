// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use harness_core::{AppId, CallId, Clock, SessionId};
use harness_host::ManualClock;
use harness_log::SessionMeta;

use super::*;
use crate::schedule::time::parse_local;
use crate::schedule::{FixedOffset, ScheduleStore};
use crate::SqliteSessionStore;

const LISBON: i32 = 0;

struct Rig {
    book: Arc<Schedules>,
    tools: Vec<Arc<dyn Tool>>,
    clock: Arc<ManualClock>,
}

fn rig() -> Rig {
    let clock = Arc::new(ManualClock::new(
        parse_local("2026-12-04 08:00", LISBON).unwrap(),
    ));
    let zone = Arc::new(FixedOffset {
        zone: "Europe/Lisbon".into(),
        minutes: LISBON,
    });
    let book = Arc::new(Schedules::new(
        ScheduleStore::in_memory().unwrap(),
        clock.clone(),
        zone,
    ));
    let sessions = SqliteSessionStore::in_memory().unwrap();
    let meta: SessionMeta = serde_json::from_value(serde_json::json!({
        "id": "s-1", "app": "com.isonomic.chat", "class": "interactive",
        "preset": {"id": "planner", "version": 2}, "title": null,
        "status": "active", "archived": false, "forked_from": null,
        "created_at": 1, "updated_at": 2, "model": "chat-small"
    }))
    .unwrap();
    futures_util::FutureExt::now_or_never(sessions.put_meta(&meta))
        .unwrap()
        .unwrap();
    let tools = tools(Arc::clone(&book), Arc::new(sessions));
    Rig { book, tools, clock }
}

fn cx(app: &str) -> ToolCtx {
    ToolCtx {
        session: SessionId::from("s-1"),
        app: AppId::from(app),
        call: CallId::from("c-1"),
        now: 0,
        child: None,
    }
}

fn input(json: serde_json::Value) -> Value {
    serde_json::from_value(json).unwrap()
}

impl Rig {
    async fn call(&self, name: &str, json: serde_json::Value) -> ToolDone {
        let tool = self.tools.iter().find(|t| t.spec().name == name).unwrap();
        match tool.call(&input(json), &cx("com.isonomic.chat")).await {
            ToolOutput::Done(done) => done,
            _ => panic!("{name} did not finish"),
        }
    }
}

fn says(done: &ToolDone) -> String {
    let texts = done.content.iter().filter_map(|b| match b {
        harness_core::Block::Text { text } => Some(text.as_str()),
        _ => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}

fn failed(done: &ToolDone) -> bool {
    done.outcome != harness_core::ToolOutcome::Ok
}

#[tokio::test]
async fn an_agent_schedules_on_its_own_sessions_preset_and_model() {
    let rig = rig();
    let done = rig
        .call(
            "schedule_prompt",
            serde_json::json!({"prompt": "What is on today?", "cron": "30 8 * * mon-fri",
                               "title": "Morning brief"}),
        )
        .await;
    assert!(!failed(&done), "{}", says(&done));
    assert!(
        says(&done).contains("sch-1") && says(&done).contains("Friday, 4 December 2026, 08:30"),
        "{}",
        says(&done)
    );
    let s = rig.book.get(None, "sch-1").unwrap();
    assert_eq!(s.owner, AppId::from("com.isonomic.chat"));
    assert_eq!(s.preset.as_str(), "planner");
    assert_eq!(s.model.as_deref(), Some("chat-small"));
    assert_eq!(s.created_by, Some(SessionId::from("s-1")));
    assert_eq!(s.title, "Morning brief");
}

#[tokio::test]
async fn at_and_in_minutes_make_a_one_off() {
    let rig = rig();
    let done = rig
        .call(
            "schedule_prompt",
            serde_json::json!({"prompt": "Stretch.", "in_minutes": 20}),
        )
        .await;
    assert!(!failed(&done), "{}", says(&done));
    let s = rig.book.get(None, "sch-1").unwrap();
    assert_eq!(s.when, When::At(rig.clock.now_ms() + 20 * 60_000));
    rig.call(
        "schedule_prompt",
        serde_json::json!({"prompt": "Call the bank.", "at": "2026-12-05 10:00"}),
    )
    .await;
    let s = rig.book.get(None, "sch-2").unwrap();
    assert_eq!(
        s.next_at,
        Some(parse_local("2026-12-05 10:00", LISBON).unwrap())
    );
}

#[tokio::test]
async fn a_bad_call_is_an_error_the_model_can_read() {
    let rig = rig();
    let cases = [
        (serde_json::json!({"prompt": "Hi."}), "Say when"),
        (
            serde_json::json!({"prompt": "Hi.", "in_minutes": 5, "cron": "@daily"}),
            "only one",
        ),
        (
            serde_json::json!({"prompt": "Hi.", "in_minutes": 0}),
            "whole number",
        ),
        (
            serde_json::json!({"prompt": "Hi.", "at": "soon"}),
            "YYYY-MM-DD HH:MM",
        ),
        (
            serde_json::json!({"prompt": "Hi.", "cron": "9am"}),
            "five fields",
        ),
        (serde_json::json!({"cron": "@daily"}), "`prompt` is needed"),
    ];
    for (json, expected) in cases {
        let done = rig.call("schedule_prompt", json.clone()).await;
        assert!(failed(&done), "{json}");
        assert!(says(&done).contains(expected), "{json}: {}", says(&done));
    }
    assert!(rig.book.list(None).unwrap().is_empty());
}

#[tokio::test]
async fn listing_and_cancelling_stay_in_the_app() {
    let rig = rig();
    let listed = rig.call("scheduled_runs", serde_json::json!({})).await;
    assert!(says(&listed).contains("No active schedules"));
    rig.call(
        "schedule_prompt",
        serde_json::json!({"prompt": "Water the plants.", "cron": "0 18 * * *"}),
    )
    .await;
    let listed = rig.call("scheduled_runs", serde_json::json!({})).await;
    assert!(
        says(&listed).contains("sch-1 · \"Water the plants.\" · on `0 18 * * *` · next Friday"),
        "{}",
        says(&listed)
    );
    // Another app's agent neither sees nor cancels it.
    let other = cx("com.isonomic.notes");
    let cancel = rig
        .tools
        .iter()
        .find(|t| t.spec().name == "cancel_schedule")
        .unwrap();
    let ToolOutput::Done(refused) = cancel
        .call(&input(serde_json::json!({"schedule": "sch-1"})), &other)
        .await
    else {
        panic!()
    };
    assert!(failed(&refused) && says(&refused).contains("No such schedule"));
    let done = rig
        .call("cancel_schedule", serde_json::json!({"schedule": "sch-1"}))
        .await;
    assert!(says(&done).contains("Cancelled sch-1"), "{}", says(&done));
    let listed = rig.call("scheduled_runs", serde_json::json!({})).await;
    assert!(says(&listed).contains("No active schedules"));
}

#[test]
fn making_a_schedule_asks_the_person_first_and_the_others_do_not() {
    let rig = rig();
    let effects: Vec<(String, Vec<Effect>)> = rig
        .tools
        .iter()
        .map(|t| (t.spec().name, t.spec().effects))
        .collect();
    assert_eq!(
        effects,
        vec![
            ("schedule_prompt".into(), vec![Effect::ActsOutward]),
            ("scheduled_runs".into(), vec![]),
            ("cancel_schedule".into(), vec![]),
        ]
    );
}
