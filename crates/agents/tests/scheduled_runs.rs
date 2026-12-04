// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Scheduled runs through the whole agents host: the engine's SQLite log
//! and schedule book in a temporary Capsule, a scripted model, and a
//! manual clock moved by hand. Tokio's clock is paused, so the
//! scheduler's naps pass only when every task is idle: no real timer is
//! waited on. A due run becomes a new conversation of the
//! schedule's app holding the prompt and its reply; a schedule outlives
//! its engine; an agent schedules through `schedule_prompt`.

use std::sync::Arc;
use std::time::Duration;

use agents::schedule::{
    Change, FixedOffset, NewSchedule, Outcome, Run, ScheduleStore, Schedules, State, When,
};
use agents::{deps::EngineLocale, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, TokenKey};
use capsule_core::{CapsulePaths, Profile, SystemClock};
use harness_core::{AppId, Clock, PresetId, SessionId};
use harness_host::{AppKind, Caller, CreateOptions, Host, Input, ManualClock, ScriptedModel};
use harness_log::SessionStore;
use registry::GrantStore;

/// 2026-12-04 08:00 UTC, a Friday.
const START: u64 = 1_796_371_200_000;
const CHAT: &str = "com.isonomic.chat";

struct Rig {
    agents: agents::EngineAgents,
    store: Arc<SqliteSessionStore>,
    book: Arc<Schedules>,
    model: Arc<ScriptedModel>,
    clock: Arc<ManualClock>,
}

async fn rig(dir: &std::path::Path, now: u64) -> Rig {
    let paths = CapsulePaths::new(dir);
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([5; 32]),
    ));
    let clock = Arc::new(ManualClock::new(now));
    let zone = Arc::new(FixedOffset {
        zone: "Europe/Lisbon".into(),
        minutes: 0,
    });
    let book = Arc::new(Schedules::new(
        ScheduleStore::open(&paths.registry_db()).unwrap(),
        clock.clone(),
        zone,
    ));
    let store = Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap());
    let model = Arc::new(ScriptedModel::default());
    let agents = agents::start(Parts {
        store: Arc::clone(&store),
        scopes: Arc::new(EngineScopes::new(apps, Arc::new(SystemClock))),
        model: model.clone(),
        locale: EngineLocale {
            zone: "Europe/Lisbon".into(),
            offset_minutes: 0,
            language: "en".into(),
        },
        profile: Profile::Standard,
        engine_tools: false,
        gateway: None,
        connections: None,
        schedules: Some(Arc::clone(&book)),
    })
    .await
    .unwrap();
    Rig {
        agents,
        store,
        book,
        model,
        clock,
    }
}

fn chat() -> Caller {
    Caller::app(CHAT, AppKind::FirstParty)
}

fn new(prompt: &str, when: When) -> NewSchedule {
    NewSchedule {
        preset: PresetId::from("chat"),
        model: None,
        title: None,
        prompt: prompt.into(),
        when,
        created_by: None,
    }
}

/// The next run that has ended (sent or failed), as the book publishes it.
async fn ended(changes: &mut tokio::sync::broadcast::Receiver<Change>) -> Run {
    loop {
        if let Change::Run(run) = changes.recv().await.unwrap() {
            if run.outcome != Outcome::Started {
                return run;
            }
        }
    }
}

/// The session's log as JSON text, once its first turn has ended: its
/// events, as a subscriber hears them, up to `turn.end`.
async fn log_after_turn(host: &Host, session: &SessionId) -> String {
    let mut feed = host.subscribe(&Caller::shell(), session, 0).await.unwrap();
    let mut events = Vec::new();
    loop {
        let event = feed.next().await.expect("the session went away");
        let value = serde_json::to_value(&event).unwrap();
        let end = value["type"] == "turn.end";
        events.push(value);
        if end {
            return serde_json::to_string(&events).unwrap();
        }
    }
}

/// A runtime on one thread with its clock paused.
fn paused() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_due_run_is_a_new_conversation_with_the_prompt_and_its_reply() {
    let dir = tempfile::tempdir().unwrap();
    let rig = rig(dir.path(), START).await;
    let mut changes = rig.book.subscribe();
    let owner = AppId::from(CHAT);
    let s = rig
        .book
        .create(
            &owner,
            new("What is on my list today?", When::At(START + 60_000)),
        )
        .unwrap();
    rig.model
        .text("Three things: the bank, the plants, the call.");

    // Not yet due: nothing runs. The paused clock moves on only once the
    // scheduler has looked and gone back to sleep.
    rig.book.wake();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(rig.book.runs(None, &s.id).unwrap().is_empty());

    rig.clock.advance(60_000);
    rig.book.wake();
    let run = ended(&mut changes).await;
    assert_eq!(
        (run.n, run.outcome, run.error.as_deref()),
        (1, Outcome::Sent, None)
    );
    assert_eq!(run.due_at, START + 60_000);
    let session = run.session.clone().unwrap();

    let log = log_after_turn(rig.agents.host(), &session).await;
    assert!(log.contains("What is on my list today?"), "{log}");
    assert!(log.contains("Three things: the bank"), "{log}");

    // It is the app's conversation, titled for the schedule, and the
    // schedule is done.
    let listed = rig.store.list_meta(Some(&owner)).await.unwrap();
    let meta = listed.iter().find(|m| m.id == session).unwrap();
    assert_eq!(meta.title.as_deref(), Some("What is on my list today?"));
    let snapshot = rig.agents.host().open_session(&chat(), &session).await;
    assert!(snapshot.is_ok());
    let s = rig.book.get(None, &s.id).unwrap();
    assert_eq!((s.state, s.next_at), (State::Done, None));
    assert_eq!(rig.book.runs(None, &s.id).unwrap(), vec![run]);
}

#[tokio::test(start_paused = true)]
async fn a_run_whose_preset_is_gone_fails_in_words_and_the_rule_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let rig = rig(dir.path(), START).await;
    let mut changes = rig.book.subscribe();
    let mut bad = new("Hello.", When::Cron("*/5 * * * *".into()));
    bad.preset = PresetId::from("no-such-preset");
    let s = rig.book.create(&AppId::from(CHAT), bad).unwrap();
    rig.clock.advance(5 * 60_000);
    rig.book.wake();
    let run = ended(&mut changes).await;
    assert_eq!(run.outcome, Outcome::Failed);
    assert_eq!(run.session, None);
    assert!(
        run.error.as_deref().unwrap().contains("could not be made"),
        "{run:?}"
    );
    let s = rig.book.get(None, &s.id).unwrap();
    assert_eq!(s.state, State::Active);
    assert_eq!(s.next_at, Some(START + 10 * 60_000));
}

#[test]
fn a_schedule_outlives_its_engine_and_a_missed_run_comes_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let first = paused();
    let id = first.block_on(async {
        let rig = rig(dir.path(), START).await;
        let s = rig
            .book
            .create(
                &AppId::from(CHAT),
                new(
                    "Good morning. Anything urgent?",
                    When::Cron("0 9 * * *".into()),
                ),
            )
            .unwrap();
        assert_eq!(s.next_at, Some(START + 3_600_000));
        s.id
    });
    drop(first);

    // The engine starts again at 10:30, after the 09:00 run was due.
    let second = paused();
    second.block_on(async {
        let rig = rig(dir.path(), START + 9_000_000).await;
        let mut changes = rig.book.subscribe();
        rig.model.text("Nothing urgent.");
        rig.book.wake();
        let run = ended(&mut changes).await;
        assert_eq!(run.schedule, id);
        assert_eq!(run.outcome, Outcome::Sent);
        assert_eq!(run.due_at, START + 3_600_000);
        assert_eq!(run.started_at, START + 9_000_000, "late, and says so");
        let log = log_after_turn(rig.agents.host(), run.session.as_ref().unwrap()).await;
        assert!(log.contains("Nothing urgent."), "{log}");
        let s = rig.book.get(None, &id).unwrap();
        assert_eq!(s.next_at, Some(START + 3_600_000 + 86_400_000), "tomorrow");
    });
}

/// An app's preset that offers the schedule tools, making one without
/// asking first (the default asks the person). No titles, so no title
/// request takes a reply from the scripted model's queue.
const PLANNER: &str =
    "id = \"planner\"\nversion = 1\nname = \"Planner\"\nclass = \"interactive\"\n\n\
    [persona]\nprompt = \"Be brief.\"\n\n\
    [model]\nid = \"local:default\"\nmax_output_tokens = 256\nreasoning = \"off\"\n\n\
    [tools]\nallow = [\"schedule_prompt\", \"scheduled_runs\", \"cancel_schedule\"]\n\n\
    [policy]\nautonomy = \"supervised\"\nallow_outward = [\"schedule_prompt\"]\n\n\
    [post_turn]\ntitle = \"off\"\n\n\
    [limits]\ntokens = 20000\nsteps = 8\nwall_ms = 60000\n";

#[tokio::test(start_paused = true)]
async fn an_agent_schedules_a_prompt_that_later_runs_on_its_preset() {
    let dir = tempfile::tempdir().unwrap();
    let rig = rig(dir.path(), START).await;
    let host = rig.agents.host();
    let preset = host.put_preset(&chat(), PLANNER.into()).await.unwrap();
    let opts = CreateOptions {
        title: None,
        location_opt_in: false,
        limits: None,
        model: None,
    };
    let session = host
        .create_session(&chat(), &preset.id, opts)
        .await
        .unwrap();
    rig.model.calls(&[(
        "schedule_prompt",
        r#"{"prompt": "Remind me to call the bank.", "in_minutes": 30, "title": "Bank"}"#,
    )]);
    rig.model.text("Done: I will remind you in 30 minutes.");
    let input = Input {
        content: vec![harness_core::Block::text(
            "Remind me in half an hour to call the bank.",
        )],
        client_ref: None,
    };
    host.send(&chat(), &session, input).await.unwrap();
    let log = log_after_turn(rig.agents.host(), &session).await;
    assert!(log.contains("Scheduled sch-1"), "{log}");

    let s = rig.book.get(Some(&AppId::from(CHAT)), "sch-1").unwrap();
    assert_eq!(s.preset.as_str(), "planner");
    assert_eq!(s.created_by.as_ref(), Some(&session));
    assert_eq!(s.when, When::At(rig.clock.now_ms() + 30 * 60_000));

    let mut changes = rig.book.subscribe();
    rig.model.text("Time to call the bank.");
    rig.clock.advance(30 * 60_000);
    rig.book.wake();
    let run = ended(&mut changes).await;
    assert_eq!(run.outcome, Outcome::Sent, "{run:?}");
    let later = run.session.unwrap();
    assert_ne!(later, session, "a new conversation");
    let log = log_after_turn(rig.agents.host(), &later).await;
    assert!(log.contains("Remind me to call the bank."), "{log}");
    assert!(log.contains("Time to call the bank."), "{log}");
    let metas = rig.store.list_meta(Some(&AppId::from(CHAT))).await.unwrap();
    let meta = metas.iter().find(|m| m.id == later).unwrap();
    assert_eq!(meta.preset.id.as_str(), "planner");
    assert_eq!(meta.title.as_deref(), Some("Bank"));
}
