// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Channels on SQLite: channels, members with their relay cursor, messages
//! and one delivery row per message and recipient. A message and its
//! deliveries are written in one transaction.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use harness_core::SessionId;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::types::{
    Author, Channel, ChannelError, ChannelId, Delivery, DeliveryState, Message, MAX_HOPS,
};

pub struct ChannelStore {
    conn: Mutex<Connection>,
}

pub(crate) fn backend(error: impl std::fmt::Display) -> ChannelError {
    ChannelError::Store(error.to_string())
}

/// A message about to be written.
pub(crate) struct NewMessage<'a> {
    pub author: &'a Author,
    pub text: &'a str,
    pub hops: u32,
    pub reply_to: Option<u64>,
    pub at: i64,
}

/// A delivery still owed, with what the pump needs to hand it.
#[derive(Clone, Debug)]
pub(crate) struct Owed {
    pub message: Message,
    pub session: SessionId,
    pub owner: String,
}

fn author_text(author: &Author) -> String {
    match author {
        Author::Person => "person".into(),
        Author::Session(s) => s.as_str().to_string(),
    }
}

fn author_of(text: String) -> Author {
    match text.as_str() {
        "person" => Author::Person,
        _ => Author::Session(SessionId::new(text)),
    }
}

fn message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        channel: ChannelId(row.get(0)?),
        seq: row.get(1)?,
        author: author_of(row.get(2)?),
        text: row.get(3)?,
        hops: row.get(4)?,
        reply_to: row.get(5)?,
        at: row.get(6)?,
    })
}

const MESSAGE_COLUMNS: &str = "channel, seq, author, text, hops, reply_to, at";

impl ChannelStore {
    /// The store in the database at `path` (the engine's registry).
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        Self::init(Connection::open(path)?)
    }

    /// An in-memory store (tests).
    pub fn in_memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS channels (
                num INTEGER PRIMARY KEY AUTOINCREMENT,
                id TEXT NOT NULL UNIQUE,
                owner TEXT NOT NULL,
                title TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS channel_members (
                channel TEXT NOT NULL,
                session TEXT NOT NULL,
                cursor INTEGER NOT NULL,
                PRIMARY KEY (channel, session)
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS channel_messages (
                channel TEXT NOT NULL,
                seq INTEGER NOT NULL,
                author TEXT NOT NULL,
                text TEXT NOT NULL,
                hops INTEGER NOT NULL,
                reply_to INTEGER,
                at INTEGER NOT NULL,
                PRIMARY KEY (channel, seq)
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS channel_deliveries (
                channel TEXT NOT NULL,
                seq INTEGER NOT NULL,
                session TEXT NOT NULL,
                state TEXT NOT NULL,
                reason TEXT,
                PRIMARY KEY (channel, seq, session)
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS channel_deliveries_by_state
                ON channel_deliveries (state);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn create(
        &self,
        owner: &str,
        title: &str,
        at: i64,
    ) -> Result<Channel, ChannelError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(backend)?;
        let next: i64 = tx
            .query_row("SELECT COALESCE(MAX(num), 0) + 1 FROM channels", [], |r| {
                r.get(0)
            })
            .map_err(backend)?;
        let id = ChannelId(format!("chn_{next:06}"));
        tx.execute(
            "INSERT INTO channels (num, id, owner, title, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![next, id.0, owner, title, at],
        )
        .map_err(backend)?;
        tx.commit().map_err(backend)?;
        Ok(Channel {
            id,
            owner: owner.to_string(),
            title: title.to_string(),
            created_at: at,
        })
    }

    pub(crate) fn channel(&self, id: &ChannelId) -> Result<Channel, ChannelError> {
        self.lock()
            .query_row(
                "SELECT id, owner, title, created_at FROM channels WHERE id = ?1",
                params![id.0],
                |r| {
                    Ok(Channel {
                        id: ChannelId(r.get(0)?),
                        owner: r.get(1)?,
                        title: r.get(2)?,
                        created_at: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(backend)?
            .ok_or(ChannelError::NotFound)
    }

    /// Add a member whose relay starts after `cursor`. Joining twice keeps
    /// the first cursor and answers `false`.
    pub(crate) fn join(
        &self,
        id: &ChannelId,
        session: &SessionId,
        cursor: u64,
    ) -> Result<bool, ChannelError> {
        let added = self
            .lock()
            .execute(
                "INSERT OR IGNORE INTO channel_members (channel, session, cursor) VALUES (?1, ?2, ?3)",
                params![id.0, session.as_str(), cursor],
            )
            .map_err(backend)?;
        Ok(added == 1)
    }

    /// Remove a member and fail what it was still owed.
    pub(crate) fn leave(&self, id: &ChannelId, session: &SessionId) -> Result<bool, ChannelError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(backend)?;
        let gone = tx
            .execute(
                "DELETE FROM channel_members WHERE channel = ?1 AND session = ?2",
                params![id.0, session.as_str()],
            )
            .map_err(backend)?;
        tx.execute(
            "UPDATE channel_deliveries SET state = 'failed', reason = 'left the channel'
             WHERE channel = ?1 AND session = ?2 AND state IN ('pending', 'handed')",
            params![id.0, session.as_str()],
        )
        .map_err(backend)?;
        tx.commit().map_err(backend)?;
        Ok(gone == 1)
    }

    pub(crate) fn members(&self, id: &ChannelId) -> Result<Vec<SessionId>, ChannelError> {
        let conn = self.lock();
        let mut st = conn
            .prepare("SELECT session FROM channel_members WHERE channel = ?1 ORDER BY session")
            .map_err(backend)?;
        let rows = st
            .query_map(params![id.0], |r| r.get::<_, String>(0))
            .map_err(backend)?;
        rows.map(|r| r.map(SessionId::new).map_err(backend))
            .collect()
    }

    /// Every membership with its owner and cursor, for the relays.
    pub(crate) fn memberships(
        &self,
    ) -> Result<Vec<(ChannelId, String, SessionId, u64)>, ChannelError> {
        let conn = self.lock();
        let mut st = conn
            .prepare(
                "SELECT m.channel, c.owner, m.session, m.cursor FROM channel_members m
                 JOIN channels c ON c.id = m.channel ORDER BY m.channel, m.session",
            )
            .map_err(backend)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    ChannelId(r.get(0)?),
                    r.get(1)?,
                    SessionId::new(r.get::<_, String>(2)?),
                    r.get(3)?,
                ))
            })
            .map_err(backend)?;
        rows.map(|r| r.map_err(backend)).collect()
    }

    fn insert_message(
        tx: &Transaction<'_>,
        id: &ChannelId,
        new: &NewMessage<'_>,
    ) -> Result<Message, ChannelError> {
        let seq: u64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM channel_messages WHERE channel = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .map_err(backend)?;
        tx.execute(
            "INSERT INTO channel_messages (channel, seq, author, text, hops, reply_to, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id.0,
                seq,
                author_text(new.author),
                new.text,
                new.hops,
                new.reply_to,
                new.at
            ],
        )
        .map_err(backend)?;
        // Every member but the author; agents only below the hop limit.
        if matches!(new.author, Author::Person) || new.hops < MAX_HOPS {
            tx.execute(
                "INSERT INTO channel_deliveries (channel, seq, session, state)
                 SELECT channel, ?2, session, 'pending' FROM channel_members
                 WHERE channel = ?1 AND session != ?3",
                params![id.0, seq, author_text(new.author)],
            )
            .map_err(backend)?;
        }
        Ok(Message {
            channel: id.clone(),
            seq,
            author: new.author.clone(),
            text: new.text.to_string(),
            hops: new.hops,
            reply_to: new.reply_to,
            at: new.at,
        })
    }

    /// Write a message and its deliveries.
    pub(crate) fn post(
        &self,
        id: &ChannelId,
        new: &NewMessage<'_>,
    ) -> Result<Message, ChannelError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(backend)?;
        let message = Self::insert_message(&tx, id, new)?;
        tx.commit().map_err(backend)?;
        Ok(message)
    }

    /// Write an agent's answer and move its relay's cursor, together; or
    /// only move the cursor when there is nothing to post.
    pub(crate) fn relay(
        &self,
        id: &ChannelId,
        session: &SessionId,
        answer: Option<&NewMessage<'_>>,
        cursor: u64,
    ) -> Result<Option<Message>, ChannelError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(backend)?;
        let still = tx
            .execute(
                "UPDATE channel_members SET cursor = ?3 WHERE channel = ?1 AND session = ?2",
                params![id.0, session.as_str(), cursor],
            )
            .map_err(backend)?;
        // A member that left meanwhile posts nothing.
        let posted = match (still, answer) {
            (1, Some(new)) => Some(Self::insert_message(&tx, id, new)?),
            _ => None,
        };
        tx.commit().map_err(backend)?;
        Ok(posted)
    }

    pub(crate) fn read(
        &self,
        id: &ChannelId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<Message>, ChannelError> {
        let conn = self.lock();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut st = conn
            .prepare(&format!(
                "SELECT {MESSAGE_COLUMNS} FROM channel_messages
                 WHERE channel = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3"
            ))
            .map_err(backend)?;
        let rows = st
            .query_map(params![id.0, after, limit], message_row)
            .map_err(backend)?;
        rows.map(|r| r.map_err(backend)).collect()
    }

    pub(crate) fn message(&self, id: &ChannelId, seq: u64) -> Result<Message, ChannelError> {
        self.lock()
            .query_row(
                &format!(
                    "SELECT {MESSAGE_COLUMNS} FROM channel_messages WHERE channel = ?1 AND seq = ?2"
                ),
                params![id.0, seq],
                message_row,
            )
            .optional()
            .map_err(backend)?
            .ok_or(ChannelError::NotFound)
    }

    pub(crate) fn deliveries(
        &self,
        id: &ChannelId,
        seq: u64,
    ) -> Result<Vec<Delivery>, ChannelError> {
        let conn = self.lock();
        let mut st = conn
            .prepare(
                "SELECT session, state, reason FROM channel_deliveries
                 WHERE channel = ?1 AND seq = ?2 ORDER BY session",
            )
            .map_err(backend)?;
        let rows = st
            .query_map(params![id.0, seq], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?))
            })
            .map_err(backend)?;
        rows.map(|r| {
            let (session, state, reason) = r.map_err(backend)?;
            Ok(Delivery {
                channel: id.clone(),
                seq,
                session: SessionId::new(session),
                state: DeliveryState::parse(&state, reason)?,
            })
        })
        .collect()
    }

    /// Deliveries in `states`, in channel and `seq` order.
    pub(crate) fn owed(&self, states: &[&str]) -> Result<Vec<Owed>, ChannelError> {
        let conn = self.lock();
        let list = states
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut st = conn
            .prepare(&format!(
                "SELECT m.channel, m.seq, m.author, m.text, m.hops, m.reply_to, m.at,
                        d.session, c.owner
                 FROM channel_deliveries d
                 JOIN channel_messages m ON m.channel = d.channel AND m.seq = d.seq
                 JOIN channels c ON c.id = d.channel
                 WHERE d.state IN ({list})
                 ORDER BY c.num, d.seq, d.session"
            ))
            .map_err(backend)?;
        let rows = st
            .query_map([], |r| {
                Ok(Owed {
                    message: message_row(r)?,
                    session: SessionId::new(r.get::<_, String>(7)?),
                    owner: r.get(8)?,
                })
            })
            .map_err(backend)?;
        rows.map(|r| r.map_err(backend)).collect()
    }

    /// Move a delivery to `state`, from any state but `delivered` and
    /// `failed`, which are final. Answers whether it moved.
    pub(crate) fn set_state(
        &self,
        id: &ChannelId,
        seq: u64,
        session: &SessionId,
        state: &DeliveryState,
    ) -> Result<bool, ChannelError> {
        let (name, reason) = state.parts();
        let moved = self
            .lock()
            .execute(
                "UPDATE channel_deliveries SET state = ?4, reason = ?5
                 WHERE channel = ?1 AND seq = ?2 AND session = ?3
                   AND state IN ('pending', 'handed') AND state != ?4",
                params![id.0, seq, session.as_str(), name, reason],
            )
            .map_err(backend)?;
        Ok(moved == 1)
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
