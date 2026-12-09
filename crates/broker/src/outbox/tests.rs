// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;
use isonomic_proto::models::{ModelChunk, StopReason};
use isonomic_proto::{ErrorCode, MAX_FRAME_BYTES};
use isonomic_proto::{Event, ServiceState, ServiceStatus};
use std::future::Future;
use std::task::{Context, Waker};

fn event(name_bytes: usize) -> ServerMessage {
    ServerMessage::Event {
        subscription: 1,
        event: Event::ServiceStatus(ServiceStatus {
            name: "x".repeat(name_bytes),
            tier: 1,
            state: ServiceState::Healthy,
            restart_count: 0,
            last_healthy_unix: None,
        }),
    }
}

#[tokio::test]
async fn a_full_budget_holds_the_sender_until_a_frame_is_written() {
    let (outbox, mut receiver) = Outbox::new(4096);
    outbox.send(event(3000)).await.unwrap();
    assert!(outbox.queued_bytes() > 3000);

    // A second frame does not fit beside the first: it waits.
    let second = outbox.clone();
    let waiting = tokio::spawn(async move { second.send(event(3000)).await });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    assert!(outbox.queued_bytes() <= 4096);

    // Writing the first frame frees its bytes, and the second goes in.
    assert!(receiver.recv().await.is_some());
    waiting.await.unwrap().unwrap();
    assert!(receiver.recv().await.is_some());
    assert_eq!(outbox.queued_bytes(), 0);
}

#[tokio::test]
async fn a_frame_larger_than_the_budget_still_goes_alone() {
    let (outbox, mut receiver) = Outbox::new(1024);
    outbox.send(event(5000)).await.unwrap();
    // The whole event part, and no more.
    assert_eq!(outbox.queued_bytes(), 768);
    assert!(receiver.recv().await.is_some());
}

fn reply(id: u64) -> ServerMessage {
    ServerMessage::Response {
        id,
        outcome: isonomic_proto::Outcome::Result(isonomic_proto::Reply::Unsubscribed {}),
    }
}

#[tokio::test]
async fn events_that_fill_their_part_never_hold_up_a_reply() {
    let (outbox, mut receiver) = Outbox::new(4096);
    outbox.send(event(2900)).await.unwrap();
    // Events past their part wait...
    let more = outbox.clone();
    let waiting = tokio::spawn(async move { more.send(event(2900)).await });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    // ...but a reply is queued at once, behind the frame already in.
    outbox.send(reply(7)).await.unwrap();
    assert!(matches!(
        receiver.recv().await,
        Some(ServerMessage::Event { .. })
    ));
    assert_eq!(receiver.recv().await, Some(reply(7)));
    waiting.await.unwrap().unwrap();
    assert!(receiver.recv().await.is_some());
}

#[tokio::test]
async fn many_tiny_frames_are_held_to_the_budget_too() {
    let (outbox, _receiver) = Outbox::new(4096);
    // Send until a send has to wait, without any clock.
    let mut queued = 0;
    let mut context = Context::from_waker(Waker::noop());
    loop {
        let send = std::pin::pin!(outbox.send(event(1)));
        if send.poll(&mut context).is_pending() {
            break;
        }
        queued += 1;
    }
    assert!(queued > 0 && queued * PER_FRAME <= 3072, "{queued}");
}

#[tokio::test]
async fn sending_after_the_writer_stopped_fails_and_frees_the_waiters() {
    let (outbox, receiver) = Outbox::new(1024);
    outbox.send(event(900)).await.unwrap();
    let second = outbox.clone();
    let waiting = tokio::spawn(async move { second.send(event(900)).await });
    tokio::task::yield_now().await;
    drop(receiver);
    assert_eq!(waiting.await.unwrap(), Err(Closed));
    assert_eq!(outbox.send(event(1)).await, Err(Closed));
}

#[tokio::test]
async fn an_event_too_large_to_frame_is_left_out_and_logged_without_its_content() {
    let (outbox, mut receiver) = Outbox::new(4096);
    let mut huge = event(1);
    if let ServerMessage::Event {
        subscription,
        event: Event::ServiceStatus(status),
    } = &mut huge
    {
        *subscription = 41;
        status.name = "secret".repeat(MAX_FRAME_BYTES / 6 + 1);
    }
    outbox.send(huge).await.unwrap();
    outbox.send(event(3)).await.unwrap();
    // Only the event after it is queued, and the outbox stays open.
    assert_eq!(receiver.try_recv(), Some(event(3)));
    assert_eq!(receiver.try_recv(), None);
    outbox.send(reply(2)).await.unwrap();
    assert_eq!(receiver.try_recv(), Some(reply(2)));
    let tail = capsule_core::log::tail();
    let line = tail
        .iter()
        .find(|line| line.contains("subscription 41"))
        .expect("the event left out is logged");
    assert!(line.contains("service_status"), "{line}");
    assert!(line.contains("bytes, over the"), "{line}");
    assert!(!line.contains("secret"), "{line}");
}

fn chunk(subscription: u64, text: String) -> ServerMessage {
    ServerMessage::Event {
        subscription,
        event: Event::ModelChunk(ModelChunk::text(text)),
    }
}

#[tokio::test]
async fn a_model_chunk_too_large_ends_its_stream_with_an_error_chunk() {
    let (outbox, mut receiver) = Outbox::new(4096);
    outbox.send(chunk(5, "a".into())).await.unwrap();
    outbox
        .send(chunk(5, "b".repeat(MAX_FRAME_BYTES + 1)))
        .await
        .unwrap();
    assert_eq!(receiver.try_recv(), Some(chunk(5, "a".into())));
    let Some(ServerMessage::Event {
        subscription: 5,
        event: Event::ModelChunk(last),
    }) = receiver.try_recv()
    else {
        panic!("no last chunk")
    };
    assert_eq!(last.stop, Some(StopReason::Error));
    assert_eq!(last.error.unwrap().code, ErrorCode::TooLarge);
    assert!(last.text.is_empty());
    // The stream is over: its later chunks are refused, so its sender
    // stops, while other subscriptions and replies still go.
    assert_eq!(outbox.send(chunk(5, "c".into())).await, Err(Closed));
    outbox.send(chunk(6, "d".into())).await.unwrap();
    outbox.send(reply(9)).await.unwrap();
    assert_eq!(receiver.try_recv(), Some(chunk(6, "d".into())));
    assert_eq!(receiver.try_recv(), Some(reply(9)));
    assert_eq!(receiver.try_recv(), None);
}

#[tokio::test]
async fn an_app_event_too_large_is_dropped_and_the_next_goes() {
    let (outbox, mut receiver) = Outbox::new(4096);
    let app_event = |data: String| ServerMessage::Event {
        subscription: 3,
        event: Event::AppEvent(isonomic_proto::AppEvent {
            topic: "notes.saved".into(),
            data: isonomic_proto::Json(serde_json::json!(data)),
            sender: None,
        }),
    };
    outbox
        .send(app_event("y".repeat(MAX_FRAME_BYTES)))
        .await
        .unwrap();
    outbox.send(app_event("small".into())).await.unwrap();
    assert_eq!(receiver.try_recv(), Some(app_event("small".into())));
    assert_eq!(receiver.try_recv(), None);
}

#[tokio::test]
async fn a_reply_too_large_is_answered_in_place_and_logged_without_its_content() {
    let (outbox, mut receiver) = Outbox::new(4096);
    let huge = ServerMessage::Response {
        id: 57,
        outcome: isonomic_proto::Outcome::Result(isonomic_proto::Reply::Logs {
            service: "db".into(),
            lines: vec!["hidden".repeat(MAX_FRAME_BYTES / 6 + 1)],
        }),
    };
    outbox.send(huge).await.unwrap();
    let Some(ServerMessage::Response {
        id: 57,
        outcome: isonomic_proto::Outcome::Error(error),
    }) = receiver.try_recv()
    else {
        panic!("no answer in place")
    };
    assert_eq!(error.code, ErrorCode::TooLarge);
    let tail = capsule_core::log::tail();
    let line = tail
        .iter()
        .find(|line| line.contains("request 57"))
        .expect("the reply answered in place is logged");
    assert!(line.contains("a logs reply"), "{line}");
    assert!(line.contains("bytes, over the"), "{line}");
    assert!(line.contains("answered too_large"), "{line}");
    assert!(!line.contains("hidden"), "{line}");
}

#[test]
fn a_replys_kind_is_its_wire_name() {
    use isonomic_proto::Reply;
    let reply = Reply::Stream {
        subscription: 1,
        model: "secret".into(),
    };
    assert_eq!(limit::reply_kind(&reply), "stream");
    assert_eq!(limit::reply_kind(&Reply::ShuttingDown {}), "shutting_down");
}

#[tokio::test]
async fn a_forgotten_stream_leaves_no_entry_and_others_are_unaffected() {
    let (outbox, mut receiver) = Outbox::new(4096);
    outbox
        .send(chunk(5, "b".repeat(MAX_FRAME_BYTES + 1)))
        .await
        .unwrap();
    assert!(receiver.try_recv().is_some());
    assert!(outbox.has_ended(5));
    // The stream's subscription has ended on the connection.
    outbox.forget(5);
    assert!(!outbox.has_ended(5));
    assert!(outbox.ended().is_empty());
    // Another subscription's chunks still go, and forgetting one that was
    // never ended changes nothing.
    outbox.forget(6);
    outbox.send(chunk(6, "d".into())).await.unwrap();
    assert_eq!(receiver.try_recv(), Some(chunk(6, "d".into())));
    assert_eq!(receiver.try_recv(), None);
}
