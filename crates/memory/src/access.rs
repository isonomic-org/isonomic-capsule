// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! [`Memories`]: the engine's side of the memory interface, for the
//! person's memory page in the shell and for apps.
//!
//! - **The shell** reads and changes every memory.
//! - **An app** reads and changes its own memory (every container of it)
//!   and, with the person's grant, the user's. Another app's memory, and
//!   an agent's, answer as if they were not there (`memory.not_found`).
//!
//! What the person writes here is saved as they wrote it: the harness's
//! rules for what a model may save do not apply to the person's own edits.
//! A reset, like every change, is committed before it is published.

use std::sync::Arc;

use capsule_core::clock::Clock;
use harness_core::{MemoryId, MemoryRef, MemoryScope, Millis};
use tokio::sync::broadcast;

use crate::model::{checked, errors, MemoryError, Place, Resolved, Saved, Write};
use crate::{Change, Memory, MemoryRecords};

/// The most memories one page holds.
pub const MAX_PAGE: usize = 200;

/// Who is asking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    /// The person, through the shell.
    Shell,
    /// An app: its own memory, and the user's when `user` is granted.
    App {
        /// The app's id.
        app: String,
        /// Whether the person lets this app use the user's memory.
        user: bool,
    },
}

impl Caller {
    /// Whether this caller may read and change a memory at `place`.
    pub fn may(&self, place: &Place) -> bool {
        if crate::rows::valid(place).is_err() {
            return false;
        }
        match self {
            Caller::Shell => true,
            Caller::App { app, user } => match place.scope {
                MemoryScope::App => place.owner == *app,
                MemoryScope::User => *user,
                _ => false,
            },
        }
    }

    /// The places this caller reads as a whole; `None` for every memory.
    fn places(&self) -> Option<Vec<Place>> {
        match self {
            Caller::Shell => None,
            Caller::App { app, user } => {
                let mut places = vec![Place::app(app, None)];
                if *user {
                    places.push(Place::user());
                }
                Some(places)
            }
        }
    }
}

/// Where a page goes on from: opaque to the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor(pub i64);

/// One page of memories, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// The current revision of each memory on the page.
    pub memories: Vec<Memory>,
    /// Where the next page starts, when there may be one.
    pub next: Option<Cursor>,
}

/// The changes one caller may see, as they are committed.
pub struct Feed {
    caller: Caller,
    changes: broadcast::Receiver<Change>,
}

/// What a [`Feed`] gives next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// A change to a memory the caller may see.
    Change(Change),
    /// The caller fell behind and missed this many changes: read again.
    Missed(u64),
    /// The store is gone.
    Closed,
}

impl Feed {
    /// The next change this caller may see.
    pub async fn next(&mut self) -> Next {
        loop {
            match self.changes.recv().await {
                Ok(change) if self.caller.may(&change.place) => return Next::Change(change),
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(n)) => return Next::Missed(n),
                Err(broadcast::error::RecvError::Closed) => return Next::Closed,
            }
        }
    }
}

/// The memory interface over the engine's store.
pub struct Memories {
    records: Arc<MemoryRecords>,
    clock: Arc<dyn Clock>,
}

fn not_found(id: &MemoryId) -> MemoryError {
    MemoryError::new(errors::NOT_FOUND, format!("There is no memory {id}."))
}

fn not_yours() -> MemoryError {
    MemoryError::new(
        errors::BAD_PLACE,
        "This caller cannot keep a memory in that place.",
    )
}

impl Memories {
    /// The interface over `records`, stamping the person's writes with
    /// `clock`, to the millisecond like the store's own writes.
    pub fn new(records: Arc<MemoryRecords>, clock: Arc<dyn Clock>) -> Self {
        Self { records, clock }
    }

    /// The store underneath, for the harness host.
    pub fn records(&self) -> &Arc<MemoryRecords> {
        &self.records
    }

    fn now(&self) -> Millis {
        u64::try_from(self.clock.now_unix_millis()).unwrap_or(0)
    }

    /// A page of memories, oldest first: within `place` (a scope, or one
    /// container), or of everything the caller may read for `None`.
    pub async fn list(
        &self,
        caller: &Caller,
        place: Option<Place>,
        after: Option<Cursor>,
        limit: usize,
    ) -> Result<Page, MemoryError> {
        let limit = limit.clamp(1, MAX_PAGE);
        let after = after.map_or(0, |c| c.0);
        let places = match place {
            Some(place) if caller.may(&place) => Some(vec![place]),
            Some(_) => return Ok(Page::default()),
            None => caller.places(),
        };
        let mut found = match places {
            None => self.records.page(None, after, limit).await?,
            Some(places) => {
                let mut all = Vec::new();
                for place in places {
                    all.extend(self.records.page(Some(place), after, limit).await?);
                }
                all.sort_by_key(|(n, _)| *n);
                all.dedup_by_key(|(n, _)| *n);
                all.truncate(limit);
                all
            }
        };
        let next = (found.len() == limit).then(|| Cursor(found[limit - 1].0));
        Ok(Page {
            memories: found.drain(..).map(|(_, m)| m).collect(),
            next,
        })
    }

    /// Memories the caller may read whose text holds every word of
    /// `query`, ignoring case: the most recently changed first.
    pub async fn search(
        &self,
        caller: &Caller,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Memory>, MemoryError> {
        let limit = limit.clamp(1, MAX_PAGE);
        self.records.find(query, caller.places(), limit).await
    }

    /// The kept revisions of a memory, oldest first. A store failure is
    /// [`errors::BACKEND`], not [`errors::NOT_FOUND`].
    pub async fn get(&self, caller: &Caller, id: &MemoryId) -> Result<Vec<Memory>, MemoryError> {
        let kept = self.records.kept_revisions(id).await?;
        match kept.first() {
            Some(m) if caller.may(&m.place) => Ok(kept),
            _ => Err(not_found(id)),
        }
    }

    /// The person's own add, or edit of `replaces`, at `place`.
    pub async fn put(
        &self,
        caller: &Caller,
        place: Place,
        text: String,
        replaces: Option<MemoryId>,
    ) -> Result<Saved, MemoryError> {
        if !caller.may(&place) {
            return Err(not_yours());
        }
        if let Some(id) = &replaces {
            // Another app's memory is not there for this caller, wherever
            // the edit asks to put it.
            self.get(caller, id).await?;
        }
        let write = Write {
            place,
            text,
            replaces,
            at: self.now(),
        };
        self.records.save(write).await
    }

    /// Delete a memory with every revision and salt.
    pub async fn forget(&self, caller: &Caller, id: &MemoryId) -> Result<MemoryRef, MemoryError> {
        self.get(caller, id).await?;
        self.records.delete(id).await
    }

    /// Delete every memory within `place` (a whole scope, or one
    /// container), in one step. Returns the revisions that were current.
    pub async fn reset(
        &self,
        caller: &Caller,
        place: Place,
    ) -> Result<Vec<MemoryRef>, MemoryError> {
        if !caller.may(&place) {
            return Err(not_yours());
        }
        self.records.delete_within(place).await
    }

    /// A reference's text, within the caller's memory only.
    pub async fn resolve(
        &self,
        caller: &Caller,
        reference: &MemoryRef,
    ) -> Result<Resolved, MemoryError> {
        match self.records.kept(reference).await? {
            Some((m, _)) if !caller.may(&m.place) => Err(not_found(&reference.id)),
            Some((m, salt)) => checked(reference, &salt, &m.text),
            None => Ok(Resolved::Deleted),
        }
    }

    /// The changes this caller may see, from now on.
    pub fn subscribe(&self, caller: Caller) -> Feed {
        Feed {
            caller,
            changes: self.records.subscribe(),
        }
    }
}
