// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The one step type, carried out by the engine's agents interface as the
//! automation's app would call it: `sessions.create` with the step's
//! preset and model, `sessions.subscribe`, `sessions.send` with the
//! instructions, then the session's events until its turn ends. Every
//! check an app's own call meets applies: its manifest, the models it may
//! use, the remote-model switch, the engine stopping.
//!
//! Nobody is there to answer. An approval the person has not already
//! given for good, or a question the agent puts, stops the turn and ends
//! the run as blocked; its session is kept, so the person can open it and
//! see where it stood. A run that outlasts its time limit is stopped the
//! same way and ends as timed out.

use std::sync::Arc;
use std::time::Duration;

use broker::agents::{Agents, AgentsAnswer};
use broker::Outbox;
use isonomic_proto::agents::schema::{Block, Event as LogEvent, TurnStop};
use isonomic_proto::agents::{CreateSession, SendInput, SessionId, SessionRef, SubscribeSession};
use isonomic_proto::{Call, Event, Manifest, Reply, ServerMessage, WireError};
use tokio::sync::{oneshot, watch};

use crate::execute::stopped;
use crate::runner::{AgentOrder, AgentRunner, BoxFuture};
use crate::store::{Ended, Status};

/// The bytes of a run's events held between the session and the run.
const QUEUE_BYTES: usize = 4 << 20;

/// Who an automation's app is now.
pub trait Owners: Send + Sync + 'static {
    /// The manifest of `app` while it is set up; `None` once it is not.
    fn manifest(&self, app: &str) -> Option<Manifest>;
}

impl Owners for broker::Apps {
    fn manifest(&self, app: &str) -> Option<Manifest> {
        self.manifests().ok()?.into_iter().find(|m| m.id == app)
    }
}

/// Runs agent steps over the engine's agents interface.
pub struct AgentStep {
    agents: Arc<dyn Agents>,
    owners: Arc<dyn Owners>,
}

impl AgentStep {
    pub fn new(agents: Arc<dyn Agents>, owners: Arc<dyn Owners>) -> Self {
        Self { agents, owners }
    }
}

fn ended(status: Status, reason: impl Into<String>) -> Ended {
    Ended {
        status,
        reason: Some(reason.into()),
        result: None,
        usage: None,
    }
}

fn refused(what: &str, e: WireError) -> Ended {
    ended(Status::Failed, format!("{what} was refused: {}", e.message))
}

/// What the run has seen of its session.
#[derive(Default)]
struct Seen {
    /// The text of the agent's last reply.
    reply: Option<String>,
}

impl Seen {
    fn with(self, mut ended: Ended) -> Ended {
        ended.result = self.reply;
        ended
    }
}

struct Run {
    agents: Arc<dyn Agents>,
    manifest: Manifest,
    session: SessionId,
}

impl Run {
    async fn call(&self, call: Call) -> Result<AgentsAnswer, WireError> {
        self.agents.answer(Some(&self.manifest), call).await
    }

    async fn reply(&self, call: Call) -> Result<Reply, WireError> {
        match self.call(call).await? {
            AgentsAnswer::Reply(reply) => Ok(reply),
            AgentsAnswer::Stream(_) => Err(WireError::new(
                isonomic_proto::ErrorCode::Internal,
                "a stream where a reply was expected",
            )),
        }
    }

    /// Stop the session's turn; what the run ends as either way.
    async fn stop(&self, then: Ended) -> Ended {
        let call = Call::SessionsCancel(SessionRef {
            session: self.session.clone(),
        });
        if let Err(e) = self.reply(call).await {
            capsule_core::log::line(&format!(
                "automations: the turn of {} was not stopped: {}",
                self.session, e.message
            ));
        }
        then
    }
}

/// The text blocks of a reply, joined.
fn text(content: &[Block]) -> Option<String> {
    let parts: Vec<&str> = content
        .iter()
        .filter_map(|b| match b {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// How a turn's end maps onto a run's.
fn turn_end(end: &isonomic_proto::agents::schema::TurnEnd) -> Ended {
    let usage = Some((end.usage.input_tokens, end.usage.output_tokens));
    let why = || {
        end.reason
            .clone()
            .or_else(|| end.error.as_ref().map(|e| e.message.clone()))
    };
    let (status, reason) = match &end.stop {
        TurnStop::Done => (Status::Succeeded, None),
        TurnStop::Cancelled => (Status::Cancelled, Some("its turn was stopped".into())),
        TurnStop::Budget => (
            Status::Failed,
            Some(why().unwrap_or_else(|| "it reached a limit".into())),
        ),
        other => (
            Status::Failed,
            Some(why().unwrap_or_else(|| format!("its turn ended: {other:?}"))),
        ),
    };
    Ended {
        status,
        reason,
        result: None,
        usage,
    }
}

async fn carry_out(
    agents: Arc<dyn Agents>,
    owners: Arc<dyn Owners>,
    order: AgentOrder,
    named: oneshot::Sender<String>,
    mut cancel: watch::Receiver<bool>,
) -> Ended {
    let Some(manifest) = owners.manifest(&order.app) else {
        return ended(Status::Failed, "its app is no longer set up");
    };
    let mut session = CreateSession::new(order.step.preset.as_str());
    session.title = Some(order.name.clone());
    session.model = order.step.model.clone();
    let create = Call::SessionsCreate(session);
    let made = agents.answer(Some(&manifest), create).await;
    let session = match made {
        Ok(AgentsAnswer::Reply(Reply::SessionCreated { session })) => session,
        Ok(_) => return ended(Status::Failed, "the session was not created"),
        Err(e) => return refused("its session", e),
    };
    let _ = named.send(session.to_string());
    let run = Run {
        agents,
        manifest,
        session: session.clone(),
    };
    let subscribe = Call::SessionsSubscribe(SubscribeSession {
        session: session.clone(),
        from_seq: 0,
    });
    let start = match run.call(subscribe).await {
        Ok(AgentsAnswer::Stream(start)) => start,
        Ok(_) => return ended(Status::Failed, "the session's events were not sent"),
        Err(e) => return refused("its session's events", e),
    };
    let (outbox, mut events) = Outbox::new(QUEUE_BYTES);
    let forward = Forward(start(1, outbox));
    let send = Call::SessionsSend(SendInput {
        session: session.clone(),
        content: vec![Block::Text {
            text: order.step.instructions.clone(),
        }],
        client_ref: Some(format!("automation:{}:{}", order.automation, order.run)),
        user_action: None,
    });
    if let Err(e) = run.reply(send).await {
        return refused("its instructions", e);
    }
    let limit = tokio::time::sleep(Duration::from_secs(order.step.wall_clock_secs));
    tokio::pin!(limit);
    let mut seen = Seen::default();
    let result = loop {
        let message = tokio::select! {
            biased;
            _ = stopped(&mut cancel) => {
                let why = ended(Status::Cancelled, "it was stopped");
                break run.stop(why).await;
            }
            _ = &mut limit => {
                let why = format!("it took longer than {} s", order.step.wall_clock_secs);
                break run.stop(ended(Status::TimedOut, why)).await;
            }
            message = events.recv() => message,
        };
        let event = match message {
            Some(ServerMessage::Event { event, .. }) => event,
            Some(_) => continue,
            None => break ended(Status::Failed, "its session's events stopped"),
        };
        let logged = match event {
            Event::SessionEvent(logged) => logged,
            Event::SessionEnded(_) => break ended(Status::Failed, "its session was removed"),
            _ => continue,
        };
        match &logged.event {
            LogEvent::Assistant(a) => {
                if let Some(reply) = text(&a.content) {
                    seen.reply = Some(reply);
                }
            }
            LogEvent::ApprovalRequest(r) => {
                let why = format!(
                    "it asked for an approval nobody was there to give: {}",
                    r.summary
                );
                break run.stop(ended(Status::Blocked, why)).await;
            }
            LogEvent::Question(_) => {
                let why = "it asked a question nobody was there to answer";
                break run.stop(ended(Status::Blocked, why)).await;
            }
            LogEvent::TurnEnd(end) => break turn_end(end),
            _ => {}
        }
    };
    drop(forward);
    seen.with(result)
}

/// The session's forwarding task, ended with the run.
struct Forward(tokio::task::JoinHandle<()>);

impl Drop for Forward {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl AgentRunner for AgentStep {
    fn run(
        &self,
        order: AgentOrder,
        session: oneshot::Sender<String>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<Ended> {
        let (agents, owners) = (Arc::clone(&self.agents), Arc::clone(&self.owners));
        Box::pin(carry_out(agents, owners, order, session, cancel))
    }
}
