// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Each unsubscribe method ends only its own kind of subscription. Over a
//! real Unix socket: `events.unsubscribe`, `sql.unsubscribe`,
//! `sessions.unsubscribe` and `system.unsubscribe` naming a model stream
//! answer `unknown_subscription` and leave it running; `models.cancel`
//! then ends it with its one `stop` chunk.

use std::sync::Arc;

use broker::{Apps, Blobs, Events, Models, ModelsAnswer, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile};
use isonomic_client::{unix_connector, Client, ClientError, Options};
use isonomic_proto::models::{ModelChunk, StopReason, StreamRequest};
use isonomic_proto::{Call, ErrorCode, Event, Manifest, Reply, ServerMessage, WireError};
use registry::GrantStore;
use tokio::sync::oneshot;

/// A model stream of "a", then, once cancelled, its `stop: cancelled`.
struct Fake;

impl Models for Fake {
    fn answer<'a>(
        &'a self,
        _: Option<&'a Manifest>,
        _: Call,
    ) -> broker::agents::BoxFuture<'a, Result<ModelsAnswer, WireError>> {
        Box::pin(async move {
            let start =
                move |subscription: u64, outbox: broker::Outbox, cancel: oneshot::Receiver<()>| {
                    tokio::spawn(async move {
                        let send = |chunk| ServerMessage::Event {
                            subscription,
                            event: Event::ModelChunk(chunk),
                        };
                        let _ = outbox.send(send(ModelChunk::text("a"))).await;
                        let _ = cancel.await;
                        let stop = ModelChunk::stop(StopReason::Cancelled);
                        let _ = outbox.send(send(stop)).await;
                    })
                };
            Ok(ModelsAnswer::Stream {
                model: "local:test".into(),
                start: Box::new(start),
            })
        })
    }
}

async fn engine(dir: &std::path::Path) -> Client {
    let paths = CapsulePaths::new(dir);
    let services = Services {
        apps: Arc::new(Apps::new(
            GrantStore::in_memory().unwrap(),
            TokenKey::fixed([5; 32]),
        )),
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(broker::NoAgents),
        models: Arc::new(Fake),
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
    Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn only_models_cancel_ends_a_model_stream() {
    let dir = tempfile::tempdir().unwrap();
    let client = engine(dir.path()).await;
    let request = StreamRequest {
        model: Some("local:test".into()),
        ..StreamRequest::default()
    };
    let (reply, mut stream) = client.subscribe(Call::ModelsStream(request)).await.unwrap();
    let Reply::Stream { subscription, .. } = reply else {
        panic!("expected a stream, got {reply:?}");
    };
    let chunk = |event: Option<Event>| match event {
        Some(Event::ModelChunk(chunk)) => chunk,
        other => panic!("expected a chunk, got {other:?}"),
    };
    assert_eq!(chunk(stream.next().await).text, "a");

    for other in [
        Call::EventsUnsubscribe { subscription },
        Call::SqlUnsubscribe { subscription },
        Call::SessionsUnsubscribe { subscription },
        Call::SystemUnsubscribe { subscription },
    ] {
        let method = other.method();
        match client.call(other).await {
            Err(ClientError::Engine(error)) => {
                assert_eq!(error.code, ErrorCode::UnknownSubscription, "{method}")
            }
            answer => panic!("{method} answered {answer:?}"),
        }
    }

    // Still running: the cancel is honoured and its stop chunk arrives.
    let cancelled = client.call(Call::ModelsCancel { subscription }).await;
    assert!(
        matches!(cancelled, Ok(Reply::Cancelled {})),
        "{cancelled:?}"
    );
    assert_eq!(chunk(stream.next().await).stop, Some(StopReason::Cancelled));
}
