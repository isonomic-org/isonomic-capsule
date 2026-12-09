// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The approvals already used, kept in `registry.db`
//! (`id_approvals_used`).
//!
//! An approval is good for one use. Before the engine acts on one it calls
//! [`UsedApprovals::record`], one insert-if-absent: the call that inserts
//! the row may act, any other is a second use and stops. The row is
//! committed before `record` answers, so a use is on disk before anything
//! acts on it.
//!
//! A row is kept until its approval expires, then swept when the store
//! opens, by the engine's clock. Expired approvals are refused on their
//! own, so a swept row is never needed again.
//!
//! Everything here fails closed: when the table cannot be read or written,
//! `record` refuses and [`Approvals::is_used`] answers "used".

use std::fmt;
use std::path::Path;

use capsule_core::clock::Clock;
use id_check::Approvals;
use id_core::Timestamp;
use id_grants::ApprovalId;
use rusqlite::params;

/// Why an approval may not be acted on.
#[derive(Debug)]
pub enum Refused {
    /// It was used before: this is a second use.
    Used,
    /// The record could not be read or written, so the use is refused.
    Store(rusqlite::Error),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::Used => f.write_str("the approval has already been used"),
            Refused::Store(e) => write!(f, "the used approvals could not be read or written: {e}"),
        }
    }
}

impl std::error::Error for Refused {}

/// The approvals already used. Cheap to clone; every clone is the one
/// record.
#[derive(Clone)]
pub struct UsedApprovals {
    store: registry::Store,
}

/// SQLite keeps signed 64-bit integers; a later time than that is kept as
/// the latest it can hold, which only keeps the row longer.
fn stored(at: Timestamp) -> i64 {
    i64::try_from(at).unwrap_or(i64::MAX)
}

impl UsedApprovals {
    /// The record in the registry at `db`, with the rows of approvals that
    /// expired by `clock`'s now removed.
    pub fn open(db: &Path, clock: &dyn Clock) -> rusqlite::Result<Self> {
        Self::on(registry::Store::open(db)?, clock)
    }

    /// The record in an open registry store, swept as [`UsedApprovals::open`]
    /// does.
    pub fn on(store: registry::Store, clock: &dyn Clock) -> rusqlite::Result<Self> {
        let now = clock.now_unix();
        store.write_blocking(move |conn| {
            conn.execute(
                "DELETE FROM id_approvals_used WHERE expires <= ?1",
                params![now],
            )
        })?;
        Ok(Self { store })
    }

    /// Record the approval `id`, valid until `expires`, as used. `Ok` means
    /// this call recorded it and the caller may act on it, once; any other
    /// answer means it must not.
    ///
    /// `expires` is the approval's own expiry, or the chain's when that
    /// comes first: the row is kept until then.
    pub fn record(&self, id: &ApprovalId, expires: Timestamp) -> Result<(), Refused> {
        let id = id.as_bytes().to_vec();
        let expires = stored(expires);
        let changed = self
            .store
            .write_blocking(move |conn| {
                conn.prepare_cached(
                    "INSERT INTO id_approvals_used (id, expires) VALUES (?1, ?2)
                     ON CONFLICT (id) DO NOTHING",
                )?
                .execute(params![id, expires])
            })
            .map_err(Refused::Store)?;
        match changed {
            1 => Ok(()),
            _ => Err(Refused::Used),
        }
    }

    /// Whether the approval `id` is recorded as used. An error reading the
    /// record is an error, not "unused".
    pub fn contains(&self, id: &ApprovalId) -> rusqlite::Result<bool> {
        let id = id.as_bytes().to_vec();
        self.store.read_blocking(move |conn| {
            conn.prepare_cached("SELECT 1 FROM id_approvals_used WHERE id = ?1")?
                .exists(params![id])
        })
    }
}

impl Approvals for UsedApprovals {
    /// Used when recorded, and also when the record cannot be read.
    fn is_used(&self, id: &ApprovalId) -> bool {
        self.contains(id).unwrap_or(true)
    }
}
