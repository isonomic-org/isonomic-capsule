// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An engine's agents host and channels over one SQLite file, on a model
//! whose replies are numbered and which can hold a reply until told.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use agents::channels::{ChannelStore, ChannelUpdate, Channels, Message};
use agents::{deps::EngineLocale, EngineAgents, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, TokenKey};
use capsule_core::{ManualClock, Profile, SystemClock};
use harness_core::future::{BoxStream, Stream};
use harness_core::{ErrorInfo, Event, SessionEvent, SessionId, Usage};
use harness_host::{Caller, CancelToken, CreateOptions, Host, ModelCaps, ModelClient};
use harness_log::{ModelEvent, ModelRequest, ModelStop, SessionStore};
use registry::GrantStore;
use tokio::sync::{broadcast, mpsc, Notify};

/// Replies `reply 1`, `reply 2`, … to reply requests, in order; titles get
/// a fixed title. `hold` makes the next reply wait for `release`.
#[derive(Default)]
pub struct NumberedModel {
    count: Mutex<u32>,
    holds: Mutex<VecDeque<Arc<Notify>>>,
}

impl NumberedModel {
    /// The next reply waits until the returned notify is notified.
    pub fn hold(&self) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        self.holds.lock().unwrap().push_back(Arc::clone(&gate));
        gate
    }

    pub fn replies(&self) -> u32 {
        *self.count.lock().unwrap()
    }
}

struct Rx(mpsc::Receiver<Result<ModelEvent, ErrorInfo>>);

impl Stream for Rx {
    type Item = Result<ModelEvent, ErrorInfo>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

impl ModelClient for NumberedModel {
    fn caps(&self, _model: &str) -> ModelCaps {
        ModelCaps {
            prefill: true,
            reasoning: false,
            tools: true,
            context_tokens: 32_768,
        }
    }

    fn stream(
        &self,
        req: ModelRequest,
        _cancel: CancelToken,
    ) -> BoxStream<'static, Result<ModelEvent, ErrorInfo>> {
        let (tx, rx) = mpsc::channel(4);
        let (text, gate) = match agents::is_title(&req) {
            true => ("A title".to_string(), None),
            false => {
                let mut count = self.count.lock().unwrap();
                *count += 1;
                (
                    format!("reply {count}"),
                    self.holds.lock().unwrap().pop_front(),
                )
            }
        };
        tokio::spawn(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            let _ = tx.send(Ok(ModelEvent::Text(text))).await;
            let done = ModelEvent::Done {
                stop: ModelStop::End,
                usage: Usage::default(),
            };
            let _ = tx.send(Ok(done)).await;
        });
        Box::pin(Rx(rx))
    }
}

pub struct Rig {
    pub agents: EngineAgents,
    pub log: Arc<SqliteSessionStore>,
    pub channels: Channels,
    pub updates: broadcast::Receiver<ChannelUpdate>,
}

impl Rig {
    pub fn host(&self) -> &Host {
        self.agents.host()
    }

    /// A chat session owned by `app`, or the shell's.
    pub async fn session(&self, app: Option<&str>) -> SessionId {
        let who = match app {
            Some(app) => Caller::app(app, harness_host::AppKind::FirstParty),
            None => Caller::shell(),
        };
        let preset = harness_core::PresetId::from("chat");
        self.host()
            .create_session(&who, &preset, CreateOptions::default())
            .await
            .unwrap()
    }

    /// The next update, within 10 s.
    pub async fn next(&mut self) -> ChannelUpdate {
        let next = tokio::time::timeout(Duration::from_secs(10), self.updates.recv());
        next.await.expect("no channel update within 10 s").unwrap()
    }

    /// Updates until a message `wanted` accepts; returns it.
    pub async fn message(&mut self, wanted: impl Fn(&Message) -> bool) -> Message {
        loop {
            if let ChannelUpdate::Message(m) = self.next().await {
                if wanted(&m) {
                    return m;
                }
            }
        }
    }

    /// A session's whole log.
    pub async fn log_of(&self, session: &SessionId) -> Vec<SessionEvent> {
        self.log.read(session, 0, 10_000).await.unwrap()
    }

    /// The text of every `user` event in a session's log.
    pub async fn inputs(&self, session: &SessionId) -> Vec<String> {
        self.log_of(session)
            .await
            .into_iter()
            .filter_map(|e| match e.event {
                Event::User(u) => match u.content.first() {
                    Some(harness_core::Block::Text { text }) => Some(text.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }
}

/// The host and channels over the database at `db`, as the engine starts
/// them: the host recovers first.
pub async fn rig(db: &Path, model: Arc<NumberedModel>) -> Rig {
    let apps = Arc::new(Apps::new(
        GrantStore::open(db).unwrap(),
        TokenKey::fixed([5; 32]),
    ));
    let log = Arc::new(SqliteSessionStore::open(db).unwrap());
    let parts = Parts {
        store: Arc::clone(&log),
        scopes: Arc::new(EngineScopes::new(apps, Arc::new(SystemClock))),
        model,
        locale: EngineLocale {
            zone: "Europe/Lisbon".into(),
            offset_minutes: 0,
            language: "en".into(),
        },
        profile: Profile::Standard,
        engine_tools: false,
        gateway: None,
        connections: None,
    };
    let agents = agents::start(parts).await.unwrap();
    let channels = Channels::start(
        ChannelStore::open(db).unwrap(),
        agents.host().clone(),
        log.clone(),
        Arc::new(ManualClock::at(1_800_000_000)),
    )
    .await
    .unwrap();
    let updates = channels.watch();
    Rig {
        agents,
        log,
        channels,
        updates,
    }
}
