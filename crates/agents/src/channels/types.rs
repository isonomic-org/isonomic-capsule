// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a channel holds, and the header that names a message in a
//! session's log.

use harness_core::{Block, SessionId};
use harness_host::HostError;

/// A message from an agent reaches the other agents only below this many
/// hops; the person sees every message.
pub const MAX_HOPS: u32 = 3;
/// The longest message text, in bytes.
pub const MAX_TEXT: usize = 32 * 1024;
/// The longest channel title, in bytes.
pub const MAX_TITLE: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChannelId(pub String);

impl std::fmt::Display for ChannelId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub id: ChannelId,
    /// The app that made it. Deliveries go to the host as this app.
    pub owner: String,
    pub title: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Author {
    Person,
    Session(SessionId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub channel: ChannelId,
    /// 1, 2, 3, … per channel.
    pub seq: u64,
    pub author: Author,
    pub text: String,
    /// 0 for the person; one more than the message an agent answered.
    pub hops: u32,
    pub reply_to: Option<u64>,
    /// Seconds since the Unix epoch.
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryState {
    /// Not yet given to the host.
    Pending,
    /// In the host's inbox, not yet in the session's log.
    Handed,
    /// In the session's log.
    Delivered,
    /// Refused for good, and why.
    Failed(String),
}

impl DeliveryState {
    pub(crate) fn parts(&self) -> (&'static str, Option<&str>) {
        match self {
            DeliveryState::Pending => ("pending", None),
            DeliveryState::Handed => ("handed", None),
            DeliveryState::Delivered => ("delivered", None),
            DeliveryState::Failed(reason) => ("failed", Some(reason)),
        }
    }

    pub(crate) fn parse(name: &str, reason: Option<String>) -> Result<Self, ChannelError> {
        Ok(match name {
            "pending" => DeliveryState::Pending,
            "handed" => DeliveryState::Handed,
            "delivered" => DeliveryState::Delivered,
            "failed" => DeliveryState::Failed(reason.unwrap_or_default()),
            other => return Err(ChannelError::Store(format!("unknown state {other:?}"))),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub channel: ChannelId,
    pub seq: u64,
    pub session: SessionId,
    pub state: DeliveryState,
}

/// What watchers are told, after it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelUpdate {
    Message(Message),
    Delivery(Delivery),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelError {
    /// No such channel or session in the caller's reach.
    NotFound,
    /// The text or title is too long, or empty.
    BadInput(&'static str),
    /// The session is not a member.
    NotAMember,
    Store(String),
    Host(String),
}

impl std::fmt::Display for ChannelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChannelError::NotFound => f.write_str("not found"),
            ChannelError::BadInput(why) => f.write_str(why),
            ChannelError::NotAMember => f.write_str("the session is not a member"),
            ChannelError::Store(e) => write!(f, "the channel store failed: {e}"),
            ChannelError::Host(e) => write!(f, "the agents host failed: {e}"),
        }
    }
}

impl std::error::Error for ChannelError {}

impl From<HostError> for ChannelError {
    fn from(e: HostError) -> Self {
        match e {
            HostError::NotFound | HostError::Unauthorized => ChannelError::NotFound,
            other => ChannelError::Host(format!("{other:?}")),
        }
    }
}

/// The header line a delivered message starts with.
pub(crate) fn header(message: &Message) -> String {
    let from = match &message.author {
        Author::Person => "the person".to_string(),
        Author::Session(s) => format!("session {s}"),
    };
    format!(
        "[channel {} message {} from {from}]",
        message.channel, message.seq
    )
}

/// The input a delivery hands the host.
pub(crate) fn content(message: &Message) -> Vec<Block> {
    vec![Block::text(format!(
        "{}\n{}",
        header(message),
        message.text
    ))]
}

/// The channel and message a `user` event's content names, if it is a
/// delivered channel message.
pub(crate) fn named(content: &[Block]) -> Option<(ChannelId, u64)> {
    let Some(Block::Text { text }) = content.first() else {
        return None;
    };
    let line = text.lines().next()?.strip_prefix("[channel ")?;
    let mut words = line.split(' ');
    let channel = words.next()?;
    let (Some("message"), Some(seq)) = (words.next(), words.next()) else {
        return None;
    };
    let seq = seq.parse().ok()?;
    channel
        .starts_with("chn_")
        .then(|| (ChannelId(channel.to_string()), seq))
}

/// The text of a reply's blocks, or `None` when there is none.
pub(crate) fn reply_text(content: &[Block]) -> Option<String> {
    let text: String = content
        .iter()
        .filter_map(|b| match b {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("");
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(author: Author) -> Message {
        Message {
            channel: ChannelId("chn_000007".into()),
            seq: 12,
            author,
            text: "Plan the trip.\nTwo days.".into(),
            hops: 0,
            reply_to: None,
            at: 1,
        }
    }

    #[test]
    fn a_delivered_message_names_itself() {
        let person = content(&message(Author::Person));
        assert_eq!(
            person,
            vec![Block::text(
                "[channel chn_000007 message 12 from the person]\nPlan the trip.\nTwo days."
            )]
        );
        assert_eq!(named(&person), Some((ChannelId("chn_000007".into()), 12)));
        let agent = content(&message(Author::Session(SessionId::new("ses_1"))));
        assert_eq!(named(&agent), Some((ChannelId("chn_000007".into()), 12)));
    }

    #[test]
    fn other_input_names_nothing() {
        for text in [
            "Plan the trip.",
            "[channel chn_1 note 3]",
            "[channel chn_1 message x from the person]",
            "[channel other message 3 from the person]",
            "",
        ] {
            assert_eq!(named(&[Block::text(text)]), None, "{text:?}");
        }
        assert_eq!(named(&[]), None);
    }

    #[test]
    fn a_reply_without_text_is_none() {
        assert_eq!(reply_text(&[Block::text("  \n")]), None);
        assert_eq!(
            reply_text(&[Block::text("Day one: "), Block::text("the old town.")]),
            Some("Day one: the old town.".into())
        );
    }
}
