// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The agent step over a stand-in agents interface that answers each call
//! as the engine's does and plays a scripted session log: a turn that ends
//! well gives its reply as the result; an approval or a question nobody is
//! there to answer stops the turn and blocks the run; the time limit and a
//! cancel stop the turn too; a refused call fails the run with its reason.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use automations::{AgentOrder, AgentRun, AgentRunner, AgentStep, Ended, Owners, Status};
use broker::agents::{Agents, AgentsAnswer, BoxFuture};
use isonomic_proto::agents::schema::{Block, SessionEvent};
use isonomic_proto::{Call, ErrorCode, Event, Manifest, Reply, ServerMessage, WireError};
use serde_json::json;
use test_support::bound;
use tokio::sync::{oneshot, watch};

const APP: &str = "com.isonomic.notes";
const SESSION: &str = "ses_1";

struct Notes;

impl Owners for Notes {
    fn manifest(&self, app: &str) -> Option<Manifest> {
        (app == APP).then(|| Manifest {
            id: APP.into(),
            name: "Notes".into(),
            version: "0.1.0".into(),
            icon: "note".into(),
            capabilities: Default::default(),
            schemas: vec![],
        })
    }
}

/// Answers as the agents interface does, and plays `log` on a subscription.
#[derive(Default)]
struct StandIn {
    log: Vec<SessionEvent>,
    /// Refuse `sessions.create` with this.
    refuse_create: Option<WireError>,
    /// Every call's method, in order, and the text each send carried.
    calls: Mutex<Vec<String>>,
    sent: Mutex<Vec<String>>,
}

fn event(seq: u64, body: serde_json::Value) -> SessionEvent {
    let mut value = json!({"session": SESSION, "seq": seq, "at": 0});
    value
        .as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    serde_json::from_value(value).expect("a session event")
}

fn reply(seq: u64, text: &str) -> SessionEvent {
    event(
        seq,
        json!({"type": "assistant", "content": [{"type": "text", "text": text}],
               "stop": "end", "stream": []}),
    )
}

fn turn_end(seq: u64, stop: &str, reason: Option<&str>) -> SessionEvent {
    let mut body = json!({"type": "turn.end", "stop": stop, "steps": 1, "duration_ms": 5,
                          "usage": {"input_tokens": 100, "output_tokens": 10}});
    if let Some(reason) = reason {
        body["reason"] = json!(reason);
    }
    event(seq, body)
}

impl Agents for StandIn {
    fn answer<'a>(
        &'a self,
        manifest: Option<&'a Manifest>,
        call: Call,
    ) -> BoxFuture<'a, Result<AgentsAnswer, WireError>> {
        assert_eq!(manifest.map(|m| m.id.as_str()), Some(APP), "as the app");
        self.calls.lock().unwrap().push(call.method().to_string());
        let answer = match call {
            Call::SessionsCreate(create) => {
                assert_eq!(create.preset.as_str(), "helper");
                assert_eq!(create.title.as_deref(), Some("Inbox digest"));
                match &self.refuse_create {
                    Some(e) => Err(e.clone()),
                    None => Ok(AgentsAnswer::Reply(Reply::SessionCreated {
                        session: SESSION.into(),
                    })),
                }
            }
            Call::SessionsSubscribe(_) => {
                let log = self.log.clone();
                Ok(AgentsAnswer::Stream(Box::new(
                    move |subscription, outbox| {
                        tokio::spawn(async move {
                            for logged in log {
                                let event = Event::SessionEvent(Box::new(logged));
                                let message = ServerMessage::Event {
                                    subscription,
                                    event,
                                };
                                if outbox.send(message).await.is_err() {
                                    return;
                                }
                            }
                            // A live session's stream stays open.
                            std::future::pending::<()>().await
                        })
                    },
                )))
            }
            Call::SessionsSend(send) => {
                for block in send.content {
                    if let Block::Text { text } = block {
                        self.sent.lock().unwrap().push(text);
                    }
                }
                Ok(AgentsAnswer::Reply(Reply::Accepted { queued: false }))
            }
            Call::SessionsCancel(_) => Ok(AgentsAnswer::Reply(Reply::Done {})),
            other => panic!("unexpected call {}", other.method()),
        };
        Box::pin(async move { answer })
    }
}

fn order(wall_clock_secs: u64) -> AgentOrder {
    AgentOrder {
        automation: "aut_1".into(),
        run: 7,
        app: APP.into(),
        name: "Inbox digest".into(),
        step: AgentRun {
            preset: "helper".into(),
            model: None,
            instructions: "Summarise the inbox".into(),
            wall_clock_secs,
        },
    }
}

/// Run `order` over `agents`; what it ended as and the session it named.
async fn run(
    agents: Arc<StandIn>,
    order: AgentOrder,
    cancel: watch::Receiver<bool>,
) -> (Ended, Option<String>) {
    let step = AgentStep::new(agents, Arc::new(Notes));
    let (session, named) = oneshot::channel();
    let ended = bound::within("the run", step.run(order, session, cancel)).await;
    (ended, named.await.ok())
}

fn calls(agents: &StandIn) -> Vec<String> {
    agents.calls.lock().unwrap().clone()
}

#[tokio::test]
async fn a_turn_that_ends_well_gives_its_last_reply_and_usage() {
    let agents = Arc::new(StandIn {
        log: vec![
            reply(3, "Looking."),
            reply(5, "Three new messages."),
            turn_end(6, "done", None),
        ],
        ..Default::default()
    });
    let (_cancel, cancelled) = watch::channel(false);
    let (ended, session) = run(Arc::clone(&agents), order(600), cancelled).await;
    assert_eq!(ended.status, Status::Succeeded, "{ended:?}");
    assert_eq!(ended.result.as_deref(), Some("Three new messages."));
    assert_eq!(ended.usage, Some((100, 10)));
    assert_eq!(session.as_deref(), Some(SESSION));
    assert_eq!(*agents.sent.lock().unwrap(), ["Summarise the inbox"]);
    assert_eq!(
        calls(&agents),
        ["sessions.create", "sessions.subscribe", "sessions.send"]
    );
}

#[tokio::test]
async fn an_approval_nobody_can_give_stops_the_turn_and_blocks_the_run() {
    let request = json!({"type": "approval.request", "approval": "apr_1",
                         "summary": "Send the digest by email", "rule": "acts_outward"});
    let agents = Arc::new(StandIn {
        log: vec![reply(3, "Sending."), event(4, request)],
        ..Default::default()
    });
    let (_cancel, cancelled) = watch::channel(false);
    let (ended, _) = run(Arc::clone(&agents), order(600), cancelled).await;
    assert_eq!(ended.status, Status::Blocked, "{ended:?}");
    let reason = ended.reason.unwrap();
    assert!(reason.contains("Send the digest by email"), "{reason}");
    assert_eq!(ended.result.as_deref(), Some("Sending."));
    assert_eq!(calls(&agents).last().unwrap(), "sessions.cancel");
}

#[tokio::test]
async fn a_question_nobody_can_answer_blocks_the_run() {
    let question = json!({"type": "question", "question": "q_1", "prompt": "Which inbox?"});
    let agents = Arc::new(StandIn {
        log: vec![event(3, question)],
        ..Default::default()
    });
    let (_cancel, cancelled) = watch::channel(false);
    let (ended, _) = run(Arc::clone(&agents), order(600), cancelled).await;
    assert_eq!(ended.status, Status::Blocked, "{ended:?}");
    assert_eq!(calls(&agents).last().unwrap(), "sessions.cancel");
}

#[tokio::test(start_paused = true)]
async fn a_run_past_its_time_limit_is_stopped() {
    // The turn never ends.
    let agents = Arc::new(StandIn {
        log: vec![reply(3, "Working.")],
        ..Default::default()
    });
    let (_cancel, cancelled) = watch::channel(false);
    let started = tokio::time::Instant::now();
    // Well inside the tests' shared bound, which paused time also moves.
    let (ended, _) = run(Arc::clone(&agents), order(20), cancelled).await;
    assert_eq!(ended.status, Status::TimedOut, "{ended:?}");
    assert_eq!(started.elapsed(), Duration::from_secs(20));
    assert_eq!(calls(&agents).last().unwrap(), "sessions.cancel");
}

#[tokio::test]
async fn a_cancel_stops_the_turn() {
    let agents = Arc::new(StandIn {
        log: vec![reply(3, "Working.")],
        ..Default::default()
    });
    let (cancel, cancelled) = watch::channel(false);
    let step = AgentStep::new(Arc::clone(&agents) as Arc<dyn Agents>, Arc::new(Notes));
    let (session, named) = oneshot::channel();
    let running = tokio::spawn(step.run(order(600), session, cancelled));
    // Once the session exists, stop the run.
    bound::within("the session", named).await.unwrap();
    cancel.send(true).unwrap();
    let ended = bound::within("the run", running).await.unwrap();
    assert_eq!(ended.status, Status::Cancelled, "{ended:?}");
    assert_eq!(calls(&agents).last().unwrap(), "sessions.cancel");
}

#[tokio::test]
async fn a_turn_that_fails_or_hits_a_budget_fails_the_run_with_its_reason() {
    for (stop, reason) in [
        ("failed", "the model could not be reached"),
        ("budget", "the token limit was reached"),
    ] {
        let agents = Arc::new(StandIn {
            log: vec![turn_end(3, stop, Some(reason))],
            ..Default::default()
        });
        let (_cancel, cancelled) = watch::channel(false);
        let (ended, _) = run(agents, order(600), cancelled).await;
        assert_eq!(ended.status, Status::Failed, "{stop}: {ended:?}");
        assert_eq!(ended.reason.as_deref(), Some(reason));
    }
}

#[tokio::test]
async fn a_refused_session_fails_the_run_without_one() {
    let agents = Arc::new(StandIn {
        refuse_create: Some(WireError::new(ErrorCode::NotFound, "no such preset")),
        ..Default::default()
    });
    let (_cancel, cancelled) = watch::channel(false);
    let (ended, session) = run(Arc::clone(&agents), order(600), cancelled).await;
    assert_eq!(ended.status, Status::Failed);
    assert_eq!(
        ended.reason.as_deref(),
        Some("its session was refused: no such preset")
    );
    assert_eq!(session, None);
    assert_eq!(calls(&agents), ["sessions.create"]);
}

#[tokio::test]
async fn an_app_no_longer_set_up_gets_no_session() {
    let agents = Arc::new(StandIn::default());
    let (_cancel, cancelled) = watch::channel(false);
    let mut other = order(600);
    other.app = "com.isonomic.gone".into();
    let (ended, session) = run(Arc::clone(&agents), other, cancelled).await;
    assert_eq!(ended.status, Status::Failed);
    assert_eq!(session, None);
    assert!(calls(&agents).is_empty());
}
