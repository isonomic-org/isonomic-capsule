// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How a model step hands its events to the host: a bounded channel the
//! host reads as the harness's stream type, and a send that gives up when
//! the step is cancelled or the host lets go, so a host that stops reading
//! never holds the model request open.

use harness_core::ErrorInfo;
use harness_host::CancelToken;
use harness_log::ModelEvent;
use tokio::sync::mpsc;

pub type Item = Result<ModelEvent, ErrorInfo>;

/// Send `item` unless the step is cancelled or the host has let go first.
/// `false` means the step should end now, dropping its request so the
/// model server frees its place even while the channel is full.
pub async fn send(tx: &mpsc::Sender<Item>, cancel: &CancelToken, item: Item) -> bool {
    tokio::select! {
        // An event with room goes through, as it always did; only a wait
        // on a full channel gives way to the cancel.
        biased;
        sent = tx.send(item) => sent.is_ok(),
        _ = cancel.cancelled() => false,
    }
}

/// The forwarding task's output, as the harness's own stream type.
pub struct Events(pub mpsc::Receiver<Item>);

impl harness_core::future::Stream for Events {
    type Item = Item;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.get_mut().0.poll_recv(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cancelled_step_stops_waiting_on_a_full_channel() {
        let (tx, _rx) = mpsc::channel(1);
        let cancel = CancelToken::default();
        assert!(send(&tx, &cancel, Ok(ModelEvent::Text("a".into()))).await);
        let waiting = send(&tx, &cancel, Ok(ModelEvent::Text("b".into())));
        cancel.cancel();
        assert!(!waiting.await);
    }

    #[tokio::test]
    async fn a_closed_channel_ends_the_step() {
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        let cancel = CancelToken::default();
        assert!(!send(&tx, &cancel, Ok(ModelEvent::Text("a".into()))).await);
    }
}
