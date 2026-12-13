// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The hold on a chat reply's finish, over bytes a test writes, on
//! tokio's paused clock: no test waits on real time.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use isonomic_model_protocol::Chat;
use isonomic_proto::providers::ProviderFormat;
use tokio::sync::watch;

use super::*;
use crate::remote::{Bytes, Remote};
use crate::remote_switch::until_off;
use crate::remote_usage::UsageTap;

const TEXT: &str = "data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"}}]}\n\n";
const FINISH: &str = "data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
const USAGE: &str = "data: {\"id\":\"c1\",\"model\":\"small\",\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":2,\"total_tokens\":13}}\n\n";
const KEEP_ALIVE: &str = ": keep-alive\n\n";

fn remote() -> Remote {
    let base = "http://127.0.0.1:9/v1";
    let http = Remote::client(base, Duration::from_secs(120));
    Remote::on(ProviderFormat::Chat, base, "test-key".into(), http)
}

/// `first`, sent at once, then `then`: `None` sends nothing more and
/// leaves the reply open; `Some(piece)` sends it every second, for ever.
/// `sent` counts the pieces sent after `first`.
fn bytes(first: String, then: Option<&'static str>, sent: Arc<AtomicUsize>) -> Bytes {
    let head = futures_util::stream::iter([Ok(bytes::Bytes::from(first))]);
    let tail = futures_util::stream::unfold((), move |()| {
        let sent = Arc::clone(&sent);
        async move {
            let Some(piece) = then else {
                return std::future::pending().await;
            };
            tokio::time::sleep(Duration::from_secs(1)).await;
            sent.fetch_add(1, Ordering::SeqCst);
            Some((Ok(bytes::Bytes::from_static(piece.as_bytes())), ()))
        }
    });
    Box::pin(head.chain(tail))
}

/// Every item of `stream`: its text, whether it finished, and the errors.
async fn read(mut stream: ChatStream) -> (String, bool, Vec<String>) {
    let (mut text, mut finished, mut errors) = (String::new(), false, Vec::new());
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => {
                text.push_str(&chunk.delta);
                finished |= chunk.finish_reason.is_some();
            }
            Err(e) => errors.push(e.to_string()),
        }
    }
    (text, finished, errors)
}

#[tokio::test(start_paused = true)]
async fn usage_after_the_finish_is_read_and_the_finish_handed_on_at_once() {
    let tap = UsageTap::default();
    let sent = Arc::default();
    let body = format!("{TEXT}{FINISH}{USAGE}data: [DONE]\n\n");
    let stream = remote().decode::<Chat>(bytes(body, None, sent), tap.clone());
    let started = tokio::time::Instant::now();
    let read = read(held(stream, Some(HOLD))).await;
    assert_eq!(read, ("Hello".into(), true, vec![]));
    assert_eq!(
        started.elapsed(),
        Duration::ZERO,
        "no wait once the reply ended"
    );
    assert_eq!(tap.spent().unwrap().input_tokens, 11);
}

#[tokio::test(start_paused = true)]
async fn a_finish_then_nothing_is_handed_on_at_the_deadline() {
    let tap = UsageTap::default();
    let sent = Arc::default();
    let body = format!("{TEXT}{FINISH}");
    let stream = remote().decode::<Chat>(bytes(body, None, sent), tap.clone());
    let started = tokio::time::Instant::now();
    let read = read(held(stream, Some(HOLD))).await;
    assert_eq!(read, ("Hello".into(), true, vec![]));
    assert_eq!(started.elapsed(), HOLD);
    assert_eq!(tap.spent(), None, "nothing reported, nothing counted");
}

#[tokio::test(start_paused = true)]
async fn keep_alives_after_the_finish_never_move_the_deadline() {
    let sent = Arc::new(AtomicUsize::new(0));
    let body = format!("{TEXT}{FINISH}");
    let stream = remote().decode::<Chat>(
        bytes(body, Some(KEEP_ALIVE), Arc::clone(&sent)),
        UsageTap::default(),
    );
    let started = tokio::time::Instant::now();
    // A deadline the keep-alives moved would never come: fail, not hang.
    let read = tokio::time::timeout(Duration::from_secs(10), read(held(stream, Some(HOLD))))
        .await
        .expect("the hold ended at its deadline");
    assert_eq!(read, ("Hello".into(), true, vec![]));
    assert_eq!(started.elapsed(), HOLD);
    // One a second, for the two seconds of the hold: some came.
    let sent = sent.load(Ordering::SeqCst);
    assert!((1..=2).contains(&sent), "{sent} keep-alives were sent");
}

#[tokio::test(start_paused = true)]
async fn a_finish_already_come_wins_over_the_switch() {
    let tap = UsageTap::default();
    let sent = Arc::default();
    let body = format!("{TEXT}{FINISH}");
    let stream = remote().decode::<Chat>(bytes(body, None, sent), tap);
    let (switch, on) = watch::channel(true);
    let reading = tokio::spawn(read(held(until_off(stream, on), Some(HOLD))));
    // The finish has come and is held; then the switch goes off.
    tokio::time::sleep(Duration::from_millis(500)).await;
    switch.send_replace(false);
    let started = tokio::time::Instant::now();
    let read = reading.await.unwrap();
    assert_eq!(read, ("Hello".into(), true, vec![]));
    assert_eq!(
        started.elapsed(),
        Duration::ZERO,
        "the hold ends with the switch"
    );
}

#[tokio::test(start_paused = true)]
async fn without_a_hold_the_finish_comes_as_it_came() {
    let sent = Arc::default();
    let body = format!("{TEXT}{FINISH}");
    let stream = remote().decode::<Chat>(bytes(body, None, sent), UsageTap::default());
    let mut stream = held(stream, None);
    assert_eq!(stream.next().await.unwrap().unwrap().delta, "Hello");
    let finish = stream.next().await.unwrap().unwrap();
    assert_eq!(finish.finish_reason.as_deref(), Some("stop"));
}
