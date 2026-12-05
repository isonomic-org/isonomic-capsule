// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Agent channels (`docs/plans/channels.md`): a durable conversation
//! between the person and agent sessions, and between those sessions.
//!
//! Every message is written with its deliveries before anyone is told. The
//! pump hands each delivery to the host's own input path, which queues it
//! behind a running turn or opens a turn on an idle session. A relay per
//! membership follows the session's log: it marks deliveries delivered and
//! posts the session's answer back to the channel.

mod pump;
mod relay;
mod store;
mod types;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use capsule_core::Clock;
use harness_core::{Event as LogEvent, Seq, SessionId};
use harness_host::{AppKind, Caller, Host};
use harness_log::SessionStore;
use tokio::sync::{broadcast, Notify};
use tokio::task::AbortHandle;

pub use store::ChannelStore;
pub use types::{
    Author, Channel, ChannelError, ChannelId, ChannelUpdate, Delivery, DeliveryState, Message,
    MAX_HOPS, MAX_TEXT, MAX_TITLE,
};

use store::NewMessage;

/// Who is asking: an app by its id, or the shell (`None`), which reaches
/// every channel.
pub type Owner<'a> = Option<&'a str>;

/// The engine's channels. Cheap to clone; every clone is the same.
#[derive(Clone)]
pub struct Channels(Arc<Inner>);

pub(crate) struct Inner {
    store: ChannelStore,
    host: Host,
    log: Arc<dyn SessionStore>,
    clock: Arc<dyn Clock>,
    updates: broadcast::Sender<ChannelUpdate>,
    kick: Arc<Notify>,
    relays: Mutex<HashMap<(ChannelId, SessionId), AbortHandle>>,
}

/// The channel's owner, as the host knows it. The shell may not send to a
/// session, so a channel is always an app's.
pub(crate) fn caller(owner: &str) -> Caller {
    Caller::app(owner, AppKind::FirstParty)
}

/// The last `seq` in a session's log; 0 for none.
async fn last_seq(log: &dyn SessionStore, session: &SessionId) -> Seq {
    let mut after = 0;
    while let Ok(page) = log.read(session, after, 512).await {
        match page.last() {
            Some(last) => after = last.seq,
            None => break,
        }
    }
    after
}

/// Every channel message named by a `user` event in a session's log.
async fn logged(log: &dyn SessionStore, session: &SessionId) -> Vec<(ChannelId, u64)> {
    let (mut after, mut found) = (0, Vec::new());
    while let Ok(page) = log.read(session, after, 512).await {
        let Some(last) = page.last() else { break };
        after = last.seq;
        found.extend(page.iter().filter_map(|e| match &e.event {
            LogEvent::User(u) => types::named(&u.content),
            _ => None,
        }));
    }
    found
}

impl Inner {
    fn relays(&self) -> MutexGuard<'_, HashMap<(ChannelId, SessionId), AbortHandle>> {
        self.relays.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Tell watchers; there may be none.
    fn publish(&self, update: ChannelUpdate) {
        let _ = self.updates.send(update);
    }

    fn set_state(&self, message: &Message, session: &SessionId, state: DeliveryState) {
        match self
            .store
            .set_state(&message.channel, message.seq, session, &state)
        {
            Ok(true) => self.publish(ChannelUpdate::Delivery(Delivery {
                channel: message.channel.clone(),
                seq: message.seq,
                session: session.clone(),
                state,
            })),
            Ok(false) => {}
            Err(e) => capsule_core::log::line(&format!(
                "channels: {} message {}: {e}",
                message.channel, message.seq
            )),
        }
    }

    /// The channel, if `who` reaches it.
    fn reach(&self, who: Owner<'_>, id: &ChannelId) -> Result<Channel, ChannelError> {
        let channel = self.store.channel(id)?;
        match who {
            Some(app) if channel.owner != app => Err(ChannelError::NotFound),
            _ => Ok(channel),
        }
    }
}

impl Channels {
    /// Recover, then start the pump and one relay per membership. Call it
    /// after [`Host::recover`]; `log` is the host's session store.
    pub async fn start(
        store: ChannelStore,
        host: Host,
        log: Arc<dyn SessionStore>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ChannelError> {
        let (updates, _) = broadcast::channel(256);
        let inner = Arc::new(Inner {
            store,
            host,
            log,
            clock,
            updates,
            kick: Arc::new(Notify::new()),
            relays: Mutex::new(HashMap::new()),
        });
        // What the host's inbox held did not survive; what reached a log did.
        let owed = inner.store.owed(&["pending", "handed"])?;
        let mut seen: HashMap<SessionId, Vec<(ChannelId, u64)>> = HashMap::new();
        for o in owed {
            if !seen.contains_key(&o.session) {
                let found = logged(inner.log.as_ref(), &o.session).await;
                seen.insert(o.session.clone(), found);
            }
            let key = (o.message.channel.clone(), o.message.seq);
            let state = match seen[&o.session].contains(&key) {
                true => DeliveryState::Delivered,
                false => DeliveryState::Pending,
            };
            inner.set_state(&o.message, &o.session, state);
        }
        for (channel, owner, session, cursor) in inner.store.memberships()? {
            relay::spawn(&inner, channel, owner, session, cursor);
        }
        tokio::spawn(pump::run(Arc::downgrade(&inner), Arc::clone(&inner.kick)));
        inner.kick.notify_one();
        Ok(Self(inner))
    }

    /// Everything written from now on, after it is written.
    pub fn watch(&self) -> broadcast::Receiver<ChannelUpdate> {
        self.0.updates.subscribe()
    }

    /// A new channel of `app`. The shell reaches it too, as it reaches
    /// every channel.
    pub fn create(&self, app: &str, title: &str) -> Result<Channel, ChannelError> {
        if app.is_empty() {
            return Err(ChannelError::BadInput("a channel is an app's"));
        }
        if title.len() > MAX_TITLE {
            return Err(ChannelError::BadInput("the title is too long"));
        }
        self.0.store.create(app, title, self.0.clock.now_unix())
    }

    pub fn channel(&self, who: Owner<'_>, id: &ChannelId) -> Result<Channel, ChannelError> {
        self.0.reach(who, id)
    }

    /// Add a session the channel's owner reaches. It sees messages posted
    /// from now on, and its answers to them are posted back.
    pub async fn join(
        &self,
        who: Owner<'_>,
        id: &ChannelId,
        session: &SessionId,
    ) -> Result<(), ChannelError> {
        let channel = self.0.reach(who, id)?;
        self.0
            .host
            .open_session(&caller(&channel.owner), session)
            .await?;
        let cursor = last_seq(self.0.log.as_ref(), session).await;
        if self.0.store.join(id, session, cursor)? {
            relay::spawn(&self.0, id.clone(), channel.owner, session.clone(), cursor);
        }
        Ok(())
    }

    /// Remove a member: its relay stops and what it was owed fails.
    pub fn leave(
        &self,
        who: Owner<'_>,
        id: &ChannelId,
        session: &SessionId,
    ) -> Result<(), ChannelError> {
        self.0.reach(who, id)?;
        if !self.0.store.leave(id, session)? {
            return Err(ChannelError::NotAMember);
        }
        if let Some(relay) = self.0.relays().remove(&(id.clone(), session.clone())) {
            relay.abort();
        }
        Ok(())
    }

    pub fn members(&self, who: Owner<'_>, id: &ChannelId) -> Result<Vec<SessionId>, ChannelError> {
        self.0.reach(who, id)?;
        self.0.store.members(id)
    }

    /// Post the person's message to every member.
    pub fn post(
        &self,
        who: Owner<'_>,
        id: &ChannelId,
        text: &str,
    ) -> Result<Message, ChannelError> {
        self.0.reach(who, id)?;
        if text.trim().is_empty() {
            return Err(ChannelError::BadInput("the message is empty"));
        }
        if text.len() > MAX_TEXT {
            return Err(ChannelError::BadInput("the message is too long"));
        }
        let new = NewMessage {
            author: &Author::Person,
            text,
            hops: 0,
            reply_to: None,
            at: self.0.clock.now_unix(),
        };
        let message = self.0.store.post(id, &new)?;
        self.0.publish(ChannelUpdate::Message(message.clone()));
        self.0.kick.notify_one();
        Ok(message)
    }

    /// Messages after `after`, oldest first, at most `limit`.
    pub fn read(
        &self,
        who: Owner<'_>,
        id: &ChannelId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<Message>, ChannelError> {
        self.0.reach(who, id)?;
        self.0.store.read(id, after, limit)
    }

    /// Where one message stands with each recipient.
    pub fn deliveries(
        &self,
        who: Owner<'_>,
        id: &ChannelId,
        seq: u64,
    ) -> Result<Vec<Delivery>, ChannelError> {
        self.0.reach(who, id)?;
        self.0.store.deliveries(id, seq)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        for relay in self.relays().values() {
            relay.abort();
        }
        // The pump wakes, finds no channels and ends.
        self.kick.notify_one();
    }
}
