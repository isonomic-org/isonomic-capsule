// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection's open subscriptions, and the limits on how many it may
//! hold at once.

use std::collections::HashMap;

use isonomic_proto::{Call, ErrorCode, Token, WireError};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::limits::Limits;

/// One open subscription: its forwarding task, the token that opened it
/// (only that caller may end it, even on the same connection) and whether
/// it is a live query.
pub(super) struct Open {
    pub(super) task: JoinHandle<()>,
    pub(super) owner: Option<Token>,
    pub(super) live: bool,
}

pub(super) type Subscriptions = HashMap<u64, Open>;

/// Drop every subscription whose task has ended, and its cancel signal, so
/// a long-lived connection does not keep one entry per stream it ever ran.
pub(super) fn forget_finished(
    subscriptions: &mut Subscriptions,
    cancels: &mut HashMap<u64, oneshot::Sender<()>>,
) {
    subscriptions.retain(|_, open| !open.task.is_finished());
    cancels.retain(|subscription, _| subscriptions.contains_key(subscription));
}

/// Whether `call` can open a subscription when it succeeds.
fn opens_subscription(call: &Call) -> bool {
    matches!(
        call,
        Call::SystemSubscribe
            | Call::EventsSubscribe { .. }
            | Call::SqlSubscribe { .. }
            | Call::SessionsSubscribe(_)
            | Call::ModelsStream(_)
            | Call::ModelsDownload(_)
    )
}

/// The refusal for `call` when the connection already holds its most
/// subscriptions, or its most live queries; checked before any work.
pub(super) fn over_limit(
    call: &Call,
    subscriptions: &Subscriptions,
    limits: &Limits,
) -> Option<WireError> {
    if !opens_subscription(call) {
        return None;
    }
    if subscriptions.len() >= limits.subscriptions_per_connection {
        let most = limits.subscriptions_per_connection;
        return Some(WireError::new(
            ErrorCode::TooLarge,
            format!("a connection may hold at most {most} subscriptions; end one first"),
        ));
    }
    let live = subscriptions.values().filter(|open| open.live).count();
    if matches!(call, Call::SqlSubscribe { .. }) && live >= limits.live_queries_per_connection {
        let most = limits.live_queries_per_connection;
        return Some(WireError::new(
            ErrorCode::TooLarge,
            format!("a connection may hold at most {most} live queries; end one first"),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(task: JoinHandle<()>, live: bool) -> Open {
        Open {
            task,
            owner: None,
            live,
        }
    }

    #[tokio::test]
    async fn finished_subscriptions_are_forgotten_and_open_ones_kept() {
        let mut ended = tokio::spawn(async {});
        (&mut ended).await.unwrap();
        let running = tokio::spawn(std::future::pending::<()>());
        let mut subscriptions = Subscriptions::new();
        subscriptions.insert(1, open(ended, false));
        subscriptions.insert(2, open(running, false));
        let mut cancels = HashMap::new();
        let (first, _first_rx) = oneshot::channel();
        let (second, _second_rx) = oneshot::channel();
        cancels.insert(1, first);
        cancels.insert(2, second);

        forget_finished(&mut subscriptions, &mut cancels);

        assert_eq!(subscriptions.keys().collect::<Vec<_>>(), [&2]);
        assert_eq!(cancels.keys().collect::<Vec<_>>(), [&2]);
        subscriptions[&2].task.abort();
    }

    #[tokio::test]
    async fn the_limits_count_subscriptions_and_live_queries_apart() {
        let limits = Limits {
            subscriptions_per_connection: 3,
            live_queries_per_connection: 1,
            ..Limits::default()
        };
        let live = Call::SqlSubscribe {
            sql: "select 1".into(),
            params: vec![],
            schema: None,
        };
        let mut subscriptions = Subscriptions::new();
        assert!(over_limit(&live, &subscriptions, &limits).is_none());
        let pending = || tokio::spawn(std::future::pending::<()>());
        subscriptions.insert(1, open(pending(), true));
        let refused = over_limit(&live, &subscriptions, &limits).unwrap();
        assert_eq!(refused.code, ErrorCode::TooLarge);
        assert!(
            refused.message.contains("live queries"),
            "{}",
            refused.message
        );
        // Other subscriptions still fit, up to the total.
        assert!(over_limit(&Call::SystemSubscribe, &subscriptions, &limits).is_none());
        subscriptions.insert(2, open(pending(), false));
        subscriptions.insert(3, open(pending(), false));
        let refused = over_limit(&Call::SystemSubscribe, &subscriptions, &limits).unwrap();
        assert!(
            refused.message.contains("3 subscriptions"),
            "{}",
            refused.message
        );
        // A call that opens nothing is never refused here.
        assert!(over_limit(&Call::SystemStatus, &subscriptions, &limits).is_none());
        for open in subscriptions.values() {
            open.task.abort();
        }
    }
}
