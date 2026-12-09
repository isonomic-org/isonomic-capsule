// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection's open subscriptions, and the limits on how many each
//! caller on it may hold at once.

use std::collections::HashMap;

use isonomic_proto::{Call, ErrorCode, Token, WireError};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::limits::Limits;
use crate::Outbox;

/// What a subscription follows, and so which call may end it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// `system.subscribe`, ended by `system.unsubscribe`.
    System,
    /// `events.subscribe`, ended by `events.unsubscribe`.
    Events,
    /// A live query, ended by `sql.unsubscribe`.
    Live,
    /// A session's stream, ended by `sessions.unsubscribe`.
    Session,
    /// A model stream, ended only by `models.cancel` (with its `stop`
    /// chunk) or on its own.
    Stream,
    /// A download being followed: the engine's, ended by no call.
    Download,
}

impl Kind {
    /// The kind of subscription an unsubscribe `call` may end, if it is one.
    pub(super) fn ended_by(call: &Call) -> Option<(Kind, u64)> {
        match *call {
            Call::SystemUnsubscribe { subscription } => Some((Kind::System, subscription)),
            Call::EventsUnsubscribe { subscription } => Some((Kind::Events, subscription)),
            Call::SqlUnsubscribe { subscription } => Some((Kind::Live, subscription)),
            Call::SessionsUnsubscribe { subscription } => Some((Kind::Session, subscription)),
            _ => None,
        }
    }
}

/// One open subscription: its forwarding task, the token that opened it
/// (only that caller may end it, even on the same connection) and what it
/// follows (only its own unsubscribe ends it).
pub(super) struct Open {
    pub(super) task: JoinHandle<()>,
    pub(super) owner: Option<Token>,
    pub(super) kind: Kind,
}

pub(super) type Subscriptions = HashMap<u64, Open>;

/// Drop every subscription whose task has ended, its cancel signal and
/// what the outbox kept for it, so a long-lived connection does not keep
/// one entry per stream it ever ran.
pub(super) fn forget_finished(
    subscriptions: &mut Subscriptions,
    cancels: &mut HashMap<u64, oneshot::Sender<()>>,
    outbox: &Outbox,
) {
    subscriptions.retain(|subscription, open| {
        let running = !open.task.is_finished();
        if !running {
            outbox.forget(*subscription);
        }
        running
    });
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

/// The refusal for `call` from `caller` (no token is the shell) when that
/// caller already holds its most subscriptions, or its most live queries,
/// on this connection; checked before any work. Each caller counts only
/// what it opened itself, so an app at its limit leaves the shell and
/// every other app on the same connection their own room.
pub(super) fn over_limit(
    call: &Call,
    caller: &Option<Token>,
    subscriptions: &Subscriptions,
    limits: &Limits,
) -> Option<WireError> {
    if !opens_subscription(call) {
        return None;
    }
    let who = if caller.is_some() {
        "an app"
    } else {
        "the shell"
    };
    let own = || subscriptions.values().filter(|open| open.owner == *caller);
    if own().count() >= limits.subscriptions_per_caller {
        let most = limits.subscriptions_per_caller;
        return Some(WireError::new(
            ErrorCode::TooLarge,
            format!("{who} may hold at most {most} subscriptions on a connection; end one first"),
        ));
    }
    let live = own().filter(|open| open.kind == Kind::Live).count();
    if matches!(call, Call::SqlSubscribe { .. }) && live >= limits.live_queries_per_caller {
        let most = limits.live_queries_per_caller;
        return Some(WireError::new(
            ErrorCode::TooLarge,
            format!("{who} may hold at most {most} live queries on a connection; end one first"),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_proto::models::ModelChunk;
    use isonomic_proto::{Event, ServerMessage};

    fn open(task: JoinHandle<()>, live: bool) -> Open {
        owned(task, None, live)
    }

    fn owned(task: JoinHandle<()>, owner: Option<Token>, live: bool) -> Open {
        let kind = if live { Kind::Live } else { Kind::Events };
        Open { task, owner, kind }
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

        // Both were model streams the outbox ended with a chunk too large.
        let (outbox, _receiver) = Outbox::new(1024);
        for subscription in [1, 2] {
            let text = "x".repeat(isonomic_proto::MAX_FRAME_BYTES + 1);
            let event = Event::ModelChunk(ModelChunk::text(text));
            let chunk = ServerMessage::Event {
                subscription,
                event,
            };
            outbox.send(chunk).await.unwrap();
            assert!(outbox.has_ended(subscription));
        }

        forget_finished(&mut subscriptions, &mut cancels, &outbox);

        assert_eq!(subscriptions.keys().collect::<Vec<_>>(), [&2]);
        assert_eq!(cancels.keys().collect::<Vec<_>>(), [&2]);
        // The finished stream's entry is gone; the running one's is kept.
        assert!(!outbox.has_ended(1));
        assert!(outbox.has_ended(2));
        subscriptions[&2].task.abort();
    }

    #[test]
    fn each_unsubscribe_names_its_own_kind() {
        let ended = |call| Kind::ended_by(&call).map(|(kind, _)| kind);
        let s = 7;
        assert_eq!(
            ended(Call::SystemUnsubscribe { subscription: s }),
            Some(Kind::System)
        );
        assert_eq!(
            ended(Call::EventsUnsubscribe { subscription: s }),
            Some(Kind::Events)
        );
        assert_eq!(
            ended(Call::SqlUnsubscribe { subscription: s }),
            Some(Kind::Live)
        );
        assert_eq!(
            ended(Call::SessionsUnsubscribe { subscription: s }),
            Some(Kind::Session)
        );
        assert_eq!(ended(Call::ModelsCancel { subscription: s }), None);
    }

    #[tokio::test]
    async fn the_limits_count_subscriptions_and_live_queries_apart() {
        let limits = Limits {
            subscriptions_per_caller: 3,
            live_queries_per_caller: 1,
            ..Limits::default()
        };
        let live = Call::SqlSubscribe {
            sql: "select 1".into(),
            params: vec![],
            schema: None,
        };
        let mut subscriptions = Subscriptions::new();
        assert!(over_limit(&live, &None, &subscriptions, &limits).is_none());
        let pending = || tokio::spawn(std::future::pending::<()>());
        subscriptions.insert(1, open(pending(), true));
        let refused = over_limit(&live, &None, &subscriptions, &limits).unwrap();
        assert_eq!(refused.code, ErrorCode::TooLarge);
        assert!(
            refused.message.contains("live queries"),
            "{}",
            refused.message
        );
        // Other subscriptions still fit, up to the total.
        assert!(over_limit(&Call::SystemSubscribe, &None, &subscriptions, &limits).is_none());
        subscriptions.insert(2, open(pending(), false));
        subscriptions.insert(3, open(pending(), false));
        let refused = over_limit(&Call::SystemSubscribe, &None, &subscriptions, &limits).unwrap();
        assert!(
            refused.message.contains("3 subscriptions"),
            "{}",
            refused.message
        );
        // A call that opens nothing is never refused here.
        assert!(over_limit(&Call::SystemStatus, &None, &subscriptions, &limits).is_none());
        for open in subscriptions.values() {
            open.task.abort();
        }
    }

    #[tokio::test]
    async fn each_caller_counts_only_its_own_subscriptions() {
        let limits = Limits {
            subscriptions_per_caller: 2,
            live_queries_per_caller: 1,
            ..Limits::default()
        };
        let busy = Some(Token::new("busy"));
        let quiet = Some(Token::new("quiet"));
        let live = Call::SqlSubscribe {
            sql: "select 1".into(),
            params: vec![],
            schema: None,
        };
        let listen = Call::EventsSubscribe {
            topics: vec![],
            app: None,
        };
        let pending = || tokio::spawn(std::future::pending::<()>());
        let mut subscriptions = Subscriptions::new();
        subscriptions.insert(1, owned(pending(), busy.clone(), true));
        subscriptions.insert(2, owned(pending(), busy.clone(), false));
        // The busy app is at both of its limits.
        let refused = over_limit(&listen, &busy, &subscriptions, &limits).unwrap();
        assert!(refused.message.starts_with("an app"), "{}", refused.message);
        assert!(over_limit(&live, &busy, &subscriptions, &limits).is_some());
        // The shell and another app on the same connection are not.
        for caller in [&None, &quiet] {
            assert!(over_limit(&Call::SystemSubscribe, caller, &subscriptions, &limits).is_none());
            assert!(over_limit(&live, caller, &subscriptions, &limits).is_none());
        }
        for open in subscriptions.values() {
            open.task.abort();
        }
    }
}
