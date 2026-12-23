// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Client tools: tools an app registers on its session and runs itself.
//! The host writes each call to the session's log, which the app reads on
//! its subscription, and resolves it with the app's `tools.result`. What
//! the engine adds is who is connected: an app counts as connected while
//! at least one session stream of its own is live (`crate::presence`).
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

/// The apps with a live session stream, and how many each has.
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
    /// A stream of `app` opened (`coming`) or ended. The host hears the
    /// app come back when its first stream opens, and hears it go when its
    /// last one ends only if a call handed to it is still open: telling
    /// it writes a status into each of the app's sessions, and a call
    /// made while the app is away is held for it anyway (`is_connected`).
    /// Counted even while the engine stops, so the counts stay balanced;
    /// only the host is spared.
    pub(crate) async fn change(
        &self,
        app: &AppId,
        coming: bool,
        host: &Host,
        gate: &StopGate,
        store: &dyn SessionStore,
    ) {
        let _order = self.order.lock().await;
        let news = match coming {
            true => self.connect(app),
            false => match self.leave(app) {
                Some(calls) => self.any_open(calls, store).await,
                None => false,
            },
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

    /// One stream of `app` ended. When it was the last, the calls handed
    /// to the app, taken under the same lock as `invoke` hands one over,
    /// so none is handed to an app that has just gone.
    fn leave(&self, app: &AppId) -> Option<Vec<(SessionId, CallId)>> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        match open.get_mut(app) {
            Some(count) if *count > 1 => {
                *count -= 1;
                None
            }
            Some(_) => {
                open.remove(app);
                let handed = self.lock_handed();
                let mine = handed.iter().filter(|(_, owner)| *owner == app);
                Some(mine.map(|(key, _)| key.clone()).collect())
            }
            None => None,
        }
    }

    /// Whether any of `calls` is still open in its session's log. Those
    /// closed (by a timeout or a cancel, which the app never answers) or
    /// gone with their session are forgotten.
    async fn any_open(&self, calls: Vec<(SessionId, CallId)>, store: &dyn SessionStore) -> bool {
        let mut open = false;
        for (session, call) in calls {
            let log = in_log(store, &session, &call).await;
            match log.made && !log.closed {
                true => open = true,
                false => {
                    self.lock_handed().remove(&(session, call));
                }
            }
        }
        open
    }

    /// Hold an app's result for `call` until the host has handed the call
    /// over. It goes straight on when the log shows the host holding the
    /// call for an app that was away (it then never hands it over), or the
    /// call already closed.
    ///
    /// The answer is the app the call was handed to, taken off the record;
    /// give it to [`Self::keep`] if the host then refuses the result.
    pub(crate) async fn handed(
        &self,
        session: &SessionId,
        call: &CallId,
        log: &InLog,
    ) -> Option<AppId> {
        let key = (session.clone(), call.clone());
        let mut ticks = self.ticks.subscribe();
        let taken = || self.lock_handed().remove(&key);
        let now = taken();
        if now.is_some() || log.held || log.closed {
            return now;
        }
        let later = tokio::time::timeout(HANDOVER, async {
            loop {
                if let Some(app) = taken() {
                    return Some(app);
                }
                if ticks.changed().await.is_err() {
                    return None;
                }
            }
        });
        later.await.ok().flatten()
    }

    /// The call is still open and the app's to answer: the host refused its
    /// result, so another one goes straight on.
    pub(crate) fn keep(&self, session: &SessionId, call: &CallId, app: AppId) {
        let key = (session.clone(), call.clone());
        self.lock_handed().insert(key, app);
    }

    /// Forget the handed-over calls of `app`'s sessions, once they are
    /// purged.
    pub(crate) fn forget(&self, app: &AppId) {
        self.lock_handed().retain(|_, owner| owner != app);
    }

    fn lock_handed(&self) -> std::sync::MutexGuard<'_, HashMap<(SessionId, CallId), AppId>> {
        self.handed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One more stream of `app`. True when it is the first, so the
    /// app has just come back.
    pub fn connect(&self, app: &AppId) -> bool {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let count = open.entry(app.clone()).or_default();
        *count += 1;
        *count == 1
    }

    /// One stream of `app` ended. True when it was the last, so the
    /// app is gone. An end with no open stream changes nothing.
    pub fn disconnect(&self, app: &AppId) -> bool {
        self.leave(app).is_some()
    }

    /// How many live streams `app` has.
    pub fn streams(&self, app: &AppId) -> usize {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        open.get(app).copied().unwrap_or(0)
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
        // Handed over under the count's lock, so an app's last stream
        // ending sees every call handed to it (`leave`).
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if !open.contains_key(app) {
            return ready(Err(ChannelError("the app is not connected".into())));
        }
        let key = (session.clone(), call.call.clone());
        self.lock_handed().insert(key, app.clone());
        drop(open);
        self.ticks.send_modify(|n| *n += 1);
        ready(Ok(()))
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
    fn an_app_is_connected_until_its_last_stream_ends() {
        let apps = ConnectedApps::default();
        let notes = AppId::from("com.isonomic.notes");
        assert!(!apps.is_connected(&notes));
        assert!(apps.connect(&notes), "the first stream brings it back");
        assert!(!apps.connect(&notes), "a second one is not news");
        assert!(apps.is_connected(&notes));
        assert!(!apps.disconnect(&notes), "one stream is still open");
        assert!(apps.is_connected(&notes));
        assert!(apps.disconnect(&notes), "the last one ended");
        assert!(!apps.is_connected(&notes));
        assert!(!apps.disconnect(&notes), "ending again changes nothing");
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
            tokio::spawn(async move {
                apps.handed(&session, &id, &made()).await;
            })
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

    #[tokio::test(start_paused = true)]
    async fn a_refused_result_leaves_the_call_with_the_app() {
        let apps = ConnectedApps::default();
        let (app, session) = (AppId::from("com.isonomic.rooms"), SessionId::from("ses_1"));
        apps.connect(&app);
        let asked = call("cal_1");
        apps.invoke(&app, &session, &asked).await.unwrap();
        let taken = apps.handed(&session, &asked.call, &made()).await;
        apps.keep(&session, &asked.call, taken.expect("it was handed over"));
        let start = tokio::time::Instant::now();
        assert!(apps.handed(&session, &asked.call, &made()).await.is_some());
        assert_eq!(start.elapsed(), Duration::ZERO, "the retry waited");
    }

    #[tokio::test]
    async fn the_last_stream_ending_names_the_calls_handed_to_the_app() {
        let apps = ConnectedApps::default();
        let (rooms, notes) = (
            AppId::from("com.isonomic.rooms"),
            AppId::from("com.isonomic.notes"),
        );
        apps.connect(&rooms);
        apps.connect(&rooms);
        apps.connect(&notes);
        let session = SessionId::from("ses_1");
        apps.invoke(&rooms, &session, &call("cal_1")).await.unwrap();
        apps.invoke(&notes, &session, &call("cal_2")).await.unwrap();
        assert_eq!(apps.streams(&rooms), 2);
        assert_eq!(apps.leave(&rooms), None, "one stream is still open");
        assert_eq!(apps.streams(&rooms), 1);
        let calls = apps.leave(&rooms).expect("the last stream ended");
        assert_eq!(calls, [(session.clone(), CallId::from("cal_1"))]);
        assert!(!apps.is_connected(&rooms));
        // Gone: nothing more is handed to it.
        assert!(apps.invoke(&rooms, &session, &call("cal_3")).await.is_err());

        // A call its log does not hold open is forgotten, and not news.
        let store = harness_log::MemoryStore::new();
        assert!(!apps.any_open(calls, &store).await);
        let left: Vec<_> = apps.lock_handed().values().cloned().collect();
        assert_eq!(left, [notes]);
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
