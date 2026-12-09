// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Client tools: tools an app registers on its session and runs itself.
//! The host writes each call to the session's log, which the app reads on
//! its subscription, and resolves it with the app's `tools.result`. What
//! the engine adds is who is connected: an app counts as connected while
//! at least one broker connection it has called on is open.
//!
//! The host writes a call to the log a moment before it starts waiting for
//! its result, and drops a result that comes in between as late. An app
//! that reads the call and answers at once can land in that gap, so a
//! result is held until the host has handed the call over (`invoke`), or
//! the host lists it as waiting for the app.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use harness_core::future::{ready, BoxFuture};
use harness_core::{AppId, CallId, Event, SessionId, ToolCall};
use harness_host::{ChannelError, ClientToolChannel, Host};
use harness_log::SessionStore;

use crate::stop_gate::StopGate;

/// The apps with a live broker connection, and how many each has.
#[derive(Debug, Default)]
pub struct ConnectedApps {
    open: Mutex<HashMap<AppId, usize>>,
    /// Held from a count's change until the host has been told, so the
    /// host hears an app go and come back in the order it happened.
    order: tokio::sync::Mutex<()>,
    /// Calls handed over and not yet answered, and a tick on each new one.
    handed: Mutex<HashMap<(SessionId, CallId), AppId>>,
    ticks: tokio::sync::watch::Sender<u64>,
}

/// The longest a result waits for the host to hand its call over. A
/// result for a call the log shows neither handed over, held nor closed
/// waits it out, then goes to the host as it would have.
const HANDOVER: Duration = Duration::from_secs(5);

impl ConnectedApps {
    /// A connection of `app` opened (`coming`) or closed; tell `host` when
    /// that brings the app back or leaves it gone. Counted even while the
    /// engine stops, so the counts stay balanced; only the host is spared.
    pub(crate) async fn change(&self, app: &AppId, coming: bool, host: &Host, gate: &StopGate) {
        let _order = self.order.lock().await;
        let news = match coming {
            true => self.connect(app),
            false => self.disconnect(app),
        };
        if !news {
            return;
        }
        if let Some(_passage) = gate.enter().await {
            match coming {
                true => host.client_connected(app).await,
                false => host.client_disconnected(app).await,
            }
        }
    }

    /// Hold an app's result for `call` until the host has handed the call
    /// over. It goes straight on when the log shows the host holding the
    /// call for an app that was away (it then never hands it over), or the
    /// call already closed.
    pub(crate) async fn handed(&self, session: &SessionId, call: &CallId, log: &InLog) {
        let key = (session.clone(), call.clone());
        let mut ticks = self.ticks.subscribe();
        let taken = || self.lock_handed().remove(&key).is_some();
        if taken() || log.held || log.closed {
            return;
        }
        let _ = tokio::time::timeout(HANDOVER, async {
            while !taken() {
                if ticks.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
    }

    /// Forget the handed-over calls of `app`'s sessions, once they are
    /// purged.
    pub(crate) fn forget(&self, app: &AppId) {
        self.lock_handed().retain(|_, owner| owner != app);
    }

    fn lock_handed(&self) -> std::sync::MutexGuard<'_, HashMap<(SessionId, CallId), AppId>> {
        self.handed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One more connection of `app`. True when it is the first, so the
    /// app has just come back.
    pub fn connect(&self, app: &AppId) -> bool {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let count = open.entry(app.clone()).or_default();
        *count += 1;
        *count == 1
    }

    /// One connection of `app` closed. True when it was the last, so the
    /// app is gone. A close with no open connection changes nothing.
    pub fn disconnect(&self, app: &AppId) -> bool {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        match open.get_mut(app) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => {
                open.remove(app);
                true
            }
            None => false,
        }
    }
}

/// What a session's log says of one tool call.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InLog {
    /// The call is one of the session's.
    pub made: bool,
    /// The host held it for an app that was away (a status naming it).
    pub held: bool,
    /// It has a result already.
    pub closed: bool,
}

/// Read `session`'s log for `call`.
pub(crate) async fn in_log(store: &dyn SessionStore, session: &SessionId, call: &CallId) -> InLog {
    let mut seen = InLog::default();
    let mut after = 0;
    loop {
        let Ok(page) = store.read(session, after, 512).await else {
            return seen;
        };
        let Some(last) = page.last() else {
            return seen;
        };
        after = last.seq;
        for e in &page {
            match &e.event {
                Event::ToolCall(c) if &c.call == call => seen.made = true,
                Event::SessionStatus(s) if s.calls.contains(call) => seen.held = true,
                Event::ToolResult(r) if &r.call == call => seen.closed = true,
                _ => {}
            }
        }
    }
}

impl ClientToolChannel for ConnectedApps {
    /// The call is already in the session's log, where the app reads it;
    /// handing it over only needs the app to be there.
    fn invoke(
        &self,
        app: &AppId,
        session: &SessionId,
        call: &ToolCall,
    ) -> BoxFuture<'static, Result<(), ChannelError>> {
        match self.is_connected(app) {
            true => {
                let key = (session.clone(), call.call.clone());
                self.lock_handed().insert(key, app.clone());
                self.ticks.send_modify(|n| *n += 1);
                ready(Ok(()))
            }
            false => ready(Err(ChannelError("the app is not connected".into()))),
        }
    }

    fn is_connected(&self, app: &AppId) -> bool {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        open.contains_key(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_connected_until_its_last_connection_closes() {
        let apps = ConnectedApps::default();
        let notes = AppId::from("com.isonomic.notes");
        assert!(!apps.is_connected(&notes));
        assert!(apps.connect(&notes), "the first connection brings it back");
        assert!(!apps.connect(&notes), "a second one is not news");
        assert!(apps.is_connected(&notes));
        assert!(!apps.disconnect(&notes), "one connection is still open");
        assert!(apps.is_connected(&notes));
        assert!(apps.disconnect(&notes), "the last one closed");
        assert!(!apps.is_connected(&notes));
        assert!(!apps.disconnect(&notes), "closing again changes nothing");
        assert!(!apps.is_connected(&notes));
    }

    fn made() -> InLog {
        InLog {
            made: true,
            ..InLog::default()
        }
    }

    fn call(id: &str) -> ToolCall {
        ToolCall {
            call: CallId::from(id),
            tool: "book_room".into(),
            kind: harness_core::ToolKind::Client,
            input: harness_core::Value::Null,
            input_raw: None,
            effects: vec![],
            batch: None,
            child: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_result_before_the_handover_waits_for_it_and_one_after_does_not() {
        let apps = std::sync::Arc::new(ConnectedApps::default());
        let (app, session) = (AppId::from("com.isonomic.rooms"), SessionId::from("ses_1"));
        apps.connect(&app);

        // The result came first: it waits until the call is handed over.
        let early = call("cal_1");
        let waiter = {
            let (apps, session, id) = (apps.clone(), session.clone(), early.call.clone());
            tokio::spawn(async move { apps.handed(&session, &id, &made()).await })
        };
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished(), "went ahead before the handover");
        let start = tokio::time::Instant::now();
        apps.invoke(&app, &session, &early).await.unwrap();
        waiter.await.unwrap();
        assert!(start.elapsed() < HANDOVER, "waited for the bound");
        assert!(apps.lock_handed().is_empty(), "the call was not forgotten");

        // Handed over first: the result goes straight on.
        let late = call("cal_2");
        apps.invoke(&app, &session, &late).await.unwrap();
        let start = tokio::time::Instant::now();
        apps.handed(&session, &late.call, &made()).await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // A call the host held for an app that was away, or one closed
        // already, goes straight on too.
        let held = InLog {
            held: true,
            ..made()
        };
        apps.handed(&session, &CallId::from("cal_3"), &held).await;
        let closed = InLog {
            closed: true,
            ..made()
        };
        apps.handed(&session, &CallId::from("cal_3"), &closed).await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // One never handed over waits out the bound, then goes on.
        apps.handed(&session, &CallId::from("cal_4"), &made()).await;
        assert_eq!(start.elapsed(), HANDOVER);
    }

    #[tokio::test]
    async fn a_purge_forgets_the_apps_handed_over_calls() {
        let apps = ConnectedApps::default();
        let (rooms, notes) = (
            AppId::from("com.isonomic.rooms"),
            AppId::from("com.isonomic.notes"),
        );
        apps.connect(&rooms);
        apps.connect(&notes);
        let (one, two) = (SessionId::from("ses_1"), SessionId::from("ses_2"));
        apps.invoke(&rooms, &one, &call("cal_1")).await.unwrap();
        apps.invoke(&notes, &two, &call("cal_1")).await.unwrap();
        apps.forget(&rooms);
        let left: Vec<_> = apps.lock_handed().values().cloned().collect();
        assert_eq!(left, [notes]);
    }
}
