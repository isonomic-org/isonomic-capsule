// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! No single event stops a connection. Over a real Unix socket, with the
//! client apps use: a durable session event too large for one frame shows
//! its reader a gap and the stream goes on; a live delta that large is
//! dropped; a model chunk that large ends its stream with an error chunk.
//! The connection is served throughout.

use std::sync::{Arc, Mutex};

use broker::{
    Agents, AgentsAnswer, Apps, Blobs, Events, Models, ModelsAnswer, Services, Sql, StackSystem,
    TokenKey,
};
use capsule_core::{CapsulePaths, FixedHardware, Profile};
use isonomic_client::{unix_connector, Client, Options, SessionUpdate};
use isonomic_proto::agents::{LiveDelta, SessionEvent, SessionId};
use isonomic_proto::models::{ModelChunk, StopReason, StreamRequest};
use isonomic_proto::{
    Call, ErrorCode, Event, Manifest, Reply, ServerMessage, WireError, MAX_FRAME_BYTES,
};
use registry::GrantStore;
use tokio::sync::oneshot;

const SESSION: &str = "ses_1";

fn user(seq: u64, text: &str) -> SessionEvent {
    serde_json::from_value(serde_json::json!({
        "session": SESSION, "seq": seq, "at": 1794646800000u64 + seq,
        "turn": "trn_1", "type": "user",
        "content": [{"type": "text", "text": text}]
    }))
    .unwrap()
}

fn delta(text: String) -> LiveDelta {
    serde_json::from_value(serde_json::json!({
        "session": SESSION, "turn": "trn_1", "step": "stp_1", "after_seq": 3,
        "block": 0, "kind": "text", "text": text
    }))
    .unwrap()
}

fn too_large() -> String {
    "x".repeat(MAX_FRAME_BYTES + 1)
}

/// Every send the fake streams made, and whether it went through; told
/// once a stream has made all of its sends.
#[derive(Clone, Default)]
struct Sent {
    sends: Arc<Mutex<Vec<bool>>>,
    done: Arc<tokio::sync::Notify>,
}

impl Sent {
    fn push(&self, ok: bool) {
        self.sends.lock().unwrap().push(ok);
    }

    /// Every send, once the stream has made them all.
    async fn all(&self) -> Vec<bool> {
        test_support::bound::within("the stream to make all its sends", self.done.notified()).await;
        self.sends.lock().unwrap().clone()
    }
}

/// A session stream of seq 1, seq 2 too large, seq 3, a delta too large,
/// a delta that fits and seq 4; a model stream of "a", a chunk too large
/// and "c".
struct Fake {
    sent: Sent,
}

impl Agents for Fake {
    fn answer<'a>(
        &'a self,
        _: Option<&'a Manifest>,
        call: Call,
    ) -> broker::agents::BoxFuture<'a, Result<AgentsAnswer, WireError>> {
        let sent = self.sent.clone();
        Box::pin(async move {
            let Call::SessionsSubscribe(_) = call else {
                return Err(WireError::new(ErrorCode::UnknownMethod, "not here"));
            };
            let start = move |subscription: u64, outbox: broker::Outbox| {
                tokio::spawn(async move {
                    let events = [
                        Event::SessionEvent(Box::new(user(1, "one"))),
                        Event::SessionEvent(Box::new(user(2, &too_large()))),
                        Event::SessionEvent(Box::new(user(3, "three"))),
                        Event::LiveDelta(delta(too_large())),
                        Event::LiveDelta(delta("fits".into())),
                        Event::SessionEvent(Box::new(user(4, "four"))),
                    ];
                    for event in events {
                        let message = ServerMessage::Event {
                            subscription,
                            event,
                        };
                        let ok = outbox.send(message).await.is_ok();
                        sent.push(ok);
                    }
                    sent.done.notify_one();
                })
            };
            Ok(AgentsAnswer::Stream(Box::new(start)))
        })
    }
}

impl Models for Fake {
    fn answer<'a>(
        &'a self,
        _: Option<&'a Manifest>,
        _: Call,
    ) -> broker::agents::BoxFuture<'a, Result<ModelsAnswer, WireError>> {
        let sent = self.sent.clone();
        Box::pin(async move {
            let start =
                move |subscription: u64, outbox: broker::Outbox, _: oneshot::Receiver<()>| {
                    tokio::spawn(async move {
                        for text in ["a".to_string(), too_large(), "c".to_string()] {
                            let message = ServerMessage::Event {
                                subscription,
                                event: Event::ModelChunk(ModelChunk::text(text)),
                            };
                            let ok = outbox.send(message).await.is_ok();
                            sent.push(ok);
                        }
                        sent.done.notify_one();
                    })
                };
            Ok(ModelsAnswer::Stream {
                model: "local:test".into(),
                start: Box::new(start),
            })
        })
    }
}

async fn engine(dir: &std::path::Path) -> (Client, Sent) {
    let paths = CapsulePaths::new(dir);
    let sent = Sent::default();
    let fake = Arc::new(Fake { sent: sent.clone() });
    let services = Services {
        apps: Arc::new(Apps::new(
            GrantStore::in_memory().unwrap(),
            TokenKey::fixed([5; 32]),
        )),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: fake.clone(),
        models: fake,
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    };
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    tokio::spawn(broker::serve(bound, system, Arc::new(services)));
    let client = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    (client, sent)
}

fn seq(update: Option<SessionUpdate>) -> u64 {
    match update {
        Some(SessionUpdate::Event(event)) => event.seq,
        other => panic!("expected an event, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_event_too_large_is_a_gap_and_the_stream_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let (client, sent) = engine(dir.path()).await;
    let session = SessionId::from(SESSION);
    let mut stream = client.agents().subscribe(&session, 0).await.unwrap();

    assert_eq!(seq(stream.next().await), 1);
    match stream.next().await {
        Some(SessionUpdate::Gap { after: 1, next: 3 }) => {}
        other => panic!("expected a gap at seq 2, got {other:?}"),
    }
    assert_eq!(seq(stream.next().await), 3);
    // The delta too large is dropped; the one that fits arrives.
    match stream.next().await {
        Some(SessionUpdate::Delta(delta)) => assert_eq!(delta.text, "fits"),
        other => panic!("expected the delta that fits, got {other:?}"),
    }
    assert_eq!(seq(stream.next().await), 4);
    assert_eq!(stream.last_seq(), 4);
    // Every send went through, so the stream went on to its end.
    assert_eq!(sent.all().await, [true; 6]);

    // The connection is still served.
    let status = client.call(Call::SystemStatus).await.unwrap();
    assert!(matches!(status, Reply::Status(_)), "{status:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_chunk_too_large_ends_its_stream_with_too_large() {
    let dir = tempfile::tempdir().unwrap();
    let (client, sent) = engine(dir.path()).await;
    let request = StreamRequest {
        model: Some("local:test".into()),
        ..StreamRequest::default()
    };
    let (_, mut stream) = client.subscribe(Call::ModelsStream(request)).await.unwrap();

    let chunk = |event: Option<Event>| match event {
        Some(Event::ModelChunk(chunk)) => chunk,
        other => panic!("expected a chunk, got {other:?}"),
    };
    assert_eq!(chunk(stream.next().await).text, "a");
    let last = chunk(stream.next().await);
    assert_eq!(last.stop, Some(StopReason::Error));
    assert_eq!(last.error.unwrap().code, ErrorCode::TooLarge);

    // The connection is still served, and the stream's later chunk was
    // refused to its sender, never sent.
    let status = client.call(Call::SystemStatus).await.unwrap();
    assert!(matches!(status, Reply::Status(_)), "{status:?}");
    assert_eq!(sent.all().await, [true, true, false]);
}
