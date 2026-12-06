// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The gate every agents call passes on its way to the host, so the
//! engine's shutdown and a call can never overlap: a call holds the gate
//! open for as long as the host works on it, and closing waits for every
//! such call before it returns. A call that arrives while the gate is
//! closing, or after, is turned away.

use tokio::sync::{RwLock, RwLockReadGuard};

/// Open until [`StopGate::close`]. The lock is fair: a call that arrives
/// once a close is waiting queues behind it, and finds the gate closed.
#[derive(Default)]
pub(crate) struct StopGate {
    closed: RwLock<bool>,
}

/// Held by a call while the host works on it.
pub(crate) struct Passage<'a>(#[allow(dead_code)] RwLockReadGuard<'a, bool>);

impl StopGate {
    /// Pass the gate; `None` once it is closing or closed.
    pub(crate) async fn enter(&self) -> Option<Passage<'_>> {
        let closed = self.closed.read().await;
        (!*closed).then_some(Passage(closed))
    }

    /// Close the gate. Returns once every call that passed it is done;
    /// none passes it again.
    pub(crate) async fn close(&self) {
        *self.closed.write().await = true;
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::StopGate;

    fn poll<F: Future>(future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    #[test]
    fn closing_waits_for_a_call_in_flight_and_turns_later_ones_away() {
        let gate = StopGate::default();
        let Poll::Ready(Some(in_flight)) = poll(pin!(gate.enter())) else {
            panic!("an open gate turned a call away");
        };

        // The close cannot finish while the call is with the host.
        let mut close = pin!(gate.close());
        assert!(poll(close.as_mut()).is_pending());
        // A call that arrives meanwhile waits behind the close: it does
        // not slip through to the host.
        let mut late = pin!(gate.enter());
        assert!(poll(late.as_mut()).is_pending());

        drop(in_flight);
        assert!(poll(close.as_mut()).is_ready());
        assert!(matches!(poll(late.as_mut()), Poll::Ready(None)));
        assert!(matches!(poll(pin!(gate.enter())), Poll::Ready(None)));
    }

    #[test]
    fn calls_pass_an_open_gate_together() {
        let gate = StopGate::default();
        let Poll::Ready(Some(_first)) = poll(pin!(gate.enter())) else {
            panic!("an open gate turned a call away");
        };
        assert!(matches!(poll(pin!(gate.enter())), Poll::Ready(Some(_))));
    }
}
