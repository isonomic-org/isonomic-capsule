// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One relay per membership: follows the session's log from its cursor,
//! marks the channel's messages delivered as they reach it, and posts the
//! reply of each turn that held one back to the channel.

use std::sync::{Arc, Weak};

use harness_core::{Event as LogEvent, Purpose, Seq, SessionId};

use super::store::NewMessage;
use super::types::{named, reply_text, Author, ChannelId, ChannelUpdate, DeliveryState};
use super::{caller, Inner, MAX_TEXT};

pub(crate) fn spawn(
    inner: &Arc<Inner>,
    channel: ChannelId,
    owner: String,
    session: SessionId,
    cursor: Seq,
) {
    let key = (channel.clone(), session.clone());
    let task = tokio::spawn(follow(
        Arc::downgrade(inner),
        channel,
        owner,
        session,
        cursor,
    ));
    if let Some(old) = inner.relays().insert(key, task.abort_handle()) {
        old.abort();
    }
}

/// What the open turn has held so far.
#[derive(Default)]
struct Turn {
    /// This channel's messages it took in, with their hops.
    held: Vec<(u64, u32)>,
    /// Whether the current step writes the reply (not a title or summary).
    reply_step: bool,
    /// The last reply text.
    text: Option<String>,
}

/// The longest prefix of `text` that fits a message.
fn fit(mut text: String) -> String {
    if text.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

async fn follow(
    inner: Weak<Inner>,
    channel: ChannelId,
    owner: String,
    session: SessionId,
    cursor: Seq,
) {
    let subscribed = match inner.upgrade() {
        Some(i) => {
            let host = i.host.clone();
            drop(i);
            host.subscribe(&caller(&owner), &session, cursor).await
        }
        None => return,
    };
    let mut sub = match subscribed {
        Ok(sub) => sub,
        Err(e) => {
            capsule_core::log::line(&format!(
                "channels: {channel} cannot follow {session}: {e:?}"
            ));
            return;
        }
    };
    let mut turn = Turn::default();
    // `None` once the session is purged.
    while let Some(event) = sub.next().await {
        let Some(inner) = inner.upgrade() else {
            return;
        };
        match &event.event {
            LogEvent::StepStart(s) => turn.reply_step = s.purpose == Purpose::Reply,
            LogEvent::User(u) => {
                let Some((named_channel, seq)) = named(&u.content) else {
                    continue;
                };
                if named_channel != channel {
                    continue;
                }
                let Ok(message) = inner.store.message(&channel, seq) else {
                    continue;
                };
                turn.held.push((seq, message.hops));
                inner.set_state(&message, &session, DeliveryState::Delivered);
            }
            LogEvent::Assistant(a) if turn.reply_step => {
                if let Some(text) = reply_text(&a.content) {
                    turn.text = Some(text);
                }
            }
            LogEvent::TurnEnd(_) => {
                let done = std::mem::take(&mut turn);
                answer(&inner, &channel, &session, done, event.seq);
            }
            _ => {}
        }
    }
}

/// Post a finished turn's answer, if it held this channel's messages and
/// wrote text, and move the cursor past it, in one write.
fn answer(inner: &Inner, channel: &ChannelId, session: &SessionId, turn: Turn, at_seq: Seq) {
    let author = Author::Session(session.clone());
    let last = turn.held.iter().map(|(seq, _)| *seq).max();
    let hops = turn.held.iter().map(|(_, hops)| *hops).max();
    let text = turn.text.map(fit);
    let new = match (last, hops, &text) {
        (Some(last), Some(hops), Some(text)) => Some(NewMessage {
            author: &author,
            text,
            hops: hops + 1,
            reply_to: Some(last),
            at: inner.clock.now_unix(),
        }),
        _ => None,
    };
    match inner.store.relay(channel, session, new.as_ref(), at_seq) {
        Ok(Some(message)) => {
            inner.publish(ChannelUpdate::Message(message));
            inner.kick.notify_one();
        }
        Ok(None) => {}
        Err(e) => capsule_core::log::line(&format!(
            "channels: {session}'s answer in {channel} was not kept: {e}"
        )),
    }
}
