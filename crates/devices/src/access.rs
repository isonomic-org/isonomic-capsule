// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The access list: what this host lets each of the person's other
//! devices do here. It lives in the registry, one row per device key
//! fingerprint, and is changed only by a person's action at this engine.

use std::collections::BTreeSet;
use std::sync::Arc;

use capsule_core::Clock;
use registry::Store;
use rusqlite::{params, OptionalExtension, Row};
use tokio::sync::{broadcast, Mutex};

use crate::{Fingerprint, Role};

/// A device not seen for this long is suspended until a person allows it
/// again at this host: 30 days.
pub const SUSPEND_AFTER_SECS: i64 = 30 * 24 * 60 * 60;

/// The longest display name kept, in characters.
const MAX_NAME: usize = 64;
/// The most apps one entry may name.
const MAX_APPS: usize = 32;
/// The longest app id kept, in bytes.
const MAX_APP: usize = 128;

/// One device's entry in this host's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub device: Fingerprint,
    /// What the person called it. Shown, never used to name it.
    pub name: String,
    pub roles: BTreeSet<Role>,
    /// The apps whose sessions it may see and drive.
    pub apps: Vec<String>,
    /// When it was first allowed here, in seconds since the Unix epoch.
    pub added: i64,
    /// When it last connected here, or was last allowed again.
    pub last_seen: Option<i64>,
    pub suspended: bool,
}

impl Entry {
    /// Whether it is suspended at `now`: marked so, or not seen for
    /// [`SUSPEND_AFTER_SECS`].
    pub fn suspended_at(&self, now: i64) -> bool {
        let last = self.last_seen.unwrap_or(self.added);
        self.suspended || now.saturating_sub(last) > SUSPEND_AFTER_SECS
    }
}

/// What a device may do here now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// No entry: this host gives it nothing.
    Unknown,
    /// It has an entry but is suspended: nothing until it is allowed again.
    Suspended,
    Allowed {
        roles: BTreeSet<Role>,
        apps: Vec<String>,
    },
}

/// A change to the list, published once it is in the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Given roles (possibly none), or allowed again.
    Allowed(Entry),
    /// This host's entry was cleared.
    Revoked(Fingerprint),
    /// It was not seen for 30 days and is now suspended.
    Suspended(Fingerprint),
}

#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    #[error("a device is named by its key fingerprint: 64 lowercase hexadecimal characters")]
    Fingerprint,
    #[error("a device's name is 1 to {MAX_NAME} characters, with no control characters")]
    Name,
    #[error(
        "an entry names at most {MAX_APPS} apps, each 1 to {MAX_APP} bytes with no spaces or \
         control characters"
    )]
    App,
    #[error("the role {} cannot be given yet: {}", .0.name(), why(*.0))]
    NotGrantable(Role),
    #[error("the registry: {0}")]
    Registry(#[from] rusqlite::Error),
}

fn why(role: Role) -> &'static str {
    match role {
        Role::Approve => "approvals from another device are not built; decide them at this host",
        _ => "not built",
    }
}

fn check_name(name: &str) -> Result<(), AccessError> {
    let count = name.chars().count();
    if count == 0 || count > MAX_NAME || name.chars().any(char::is_control) {
        return Err(AccessError::Name);
    }
    Ok(())
}

fn check_apps(apps: &[String]) -> Result<(), AccessError> {
    let bad = |a: &String| {
        a.is_empty() || a.len() > MAX_APP || a.chars().any(|c| c.is_whitespace() || c.is_control())
    };
    if apps.len() > MAX_APPS || apps.iter().any(bad) {
        return Err(AccessError::App);
    }
    Ok(())
}

fn roles_text(roles: &BTreeSet<Role>) -> String {
    roles
        .iter()
        .map(|r| r.name())
        .collect::<Vec<_>>()
        .join("\n")
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').filter(|l| !l.is_empty())
}

fn entry(row: &Row<'_>) -> rusqlite::Result<Entry> {
    let device: String = row.get(0)?;
    let roles: String = row.get(2)?;
    let apps: String = row.get(3)?;
    Ok(Entry {
        // Only parsed fingerprints are ever written.
        device: Fingerprint(device),
        name: row.get(1)?,
        // A role this build does not know gives nothing.
        roles: lines(&roles).filter_map(Role::parse).collect(),
        apps: lines(&apps).map(str::to_string).collect(),
        added: row.get(4)?,
        last_seen: row.get(5)?,
        suspended: row.get::<_, i64>(6)? != 0,
    })
}

const SELECT: &str =
    "SELECT device, name, roles, apps, added, last_seen, suspended FROM device_access";

/// The access list, over the registry.
pub struct AccessList {
    store: Store,
    clock: Arc<dyn Clock>,
    changes: broadcast::Sender<Change>,
    /// Held across each write and its notice, so notices go out in the
    /// order the writes were made.
    order: Mutex<()>,
}

impl AccessList {
    pub fn new(store: Store, clock: Arc<dyn Clock>) -> Self {
        let (changes, _) = broadcast::channel(64);
        Self {
            store,
            clock,
            changes,
            order: Mutex::new(()),
        }
    }

    /// Every change from now on, each after it is in the registry.
    pub fn changes(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    fn publish(&self, change: Change) {
        // Nobody listening is not an error.
        let _ = self.changes.send(change);
    }

    /// Every entry, by fingerprint.
    pub async fn list(&self) -> Result<Vec<Entry>, AccessError> {
        Ok(self
            .store
            .read(|conn| {
                let mut rows = conn.prepare_cached(&format!("{SELECT} ORDER BY device"))?;
                let all = rows.query_map([], entry)?;
                all.collect()
            })
            .await?)
    }

    /// One device's entry.
    pub async fn get(&self, device: &Fingerprint) -> Result<Option<Entry>, AccessError> {
        let device = device.0.clone();
        Ok(self
            .store
            .read(move |conn| {
                conn.prepare_cached(&format!("{SELECT} WHERE device = ?1"))?
                    .query_row(params![device], entry)
                    .optional()
            })
            .await?)
    }

    /// What `device` may do here now. Reads only.
    pub async fn access(&self, device: &Fingerprint) -> Result<Access, AccessError> {
        let now = self.clock.now_unix();
        Ok(match self.get(device).await? {
            None => Access::Unknown,
            Some(e) if e.suspended_at(now) => Access::Suspended,
            Some(e) => Access::Allowed {
                roles: e.roles,
                apps: e.apps,
            },
        })
    }

    /// Give `device` exactly `roles` here, for the sessions of `apps`.
    /// This is a person's action at this engine and nothing else may call
    /// it. It also allows a suspended device again. A device given no
    /// roles keeps its entry and may do nothing.
    pub async fn allow(
        &self,
        device: &Fingerprint,
        name: &str,
        roles: &[Role],
        apps: &[String],
    ) -> Result<Entry, AccessError> {
        check_name(name)?;
        check_apps(apps)?;
        if let Some(role) = roles.iter().find(|r| !r.grantable()) {
            return Err(AccessError::NotGrantable(*role));
        }
        let roles: BTreeSet<Role> = roles.iter().copied().collect();
        let now = self.clock.now_unix();
        let _order = self.order.lock().await;
        let (device, name, apps_text, roles_text) = (
            device.0.clone(),
            name.to_string(),
            apps.join("\n"),
            roles_text(&roles),
        );
        let written = self
            .store
            .write(move |conn| {
                conn.prepare_cached(
                    "INSERT INTO device_access
                        (device, name, roles, apps, added, last_seen, suspended)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5, 0)
                     ON CONFLICT(device) DO UPDATE SET name = excluded.name,
                        roles = excluded.roles, apps = excluded.apps,
                        last_seen = excluded.last_seen, suspended = 0",
                )?
                .execute(params![device, name, roles_text, apps_text, now])?;
                conn.prepare_cached(&format!("{SELECT} WHERE device = ?1"))?
                    .query_row(params![device], entry)
            })
            .await?;
        self.publish(Change::Allowed(written.clone()));
        Ok(written)
    }

    /// "Revoke access": clear this host's entry for `device`. The device
    /// stays one of the person's devices and keeps what other hosts gave
    /// it. Answers whether there was an entry.
    pub async fn revoke(&self, device: &Fingerprint) -> Result<bool, AccessError> {
        let _order = self.order.lock().await;
        let key = device.0.clone();
        let removed = self
            .store
            .write(move |conn| {
                conn.prepare_cached("DELETE FROM device_access WHERE device = ?1")?
                    .execute(params![key])
            })
            .await?;
        if removed > 0 {
            self.publish(Change::Revoked(device.clone()));
        }
        Ok(removed > 0)
    }

    /// `device` connected here: note when, and answer what it may do. A
    /// device not seen for [`SUSPEND_AFTER_SECS`] is marked suspended
    /// instead, and stays so until it is allowed again.
    pub async fn seen(&self, device: &Fingerprint) -> Result<Access, AccessError> {
        let now = self.clock.now_unix();
        let _order = self.order.lock().await;
        let key = device.0.clone();
        let (access, newly_suspended) = self
            .store
            .write(move |conn| {
                let tx = conn.transaction()?;
                let found = tx
                    .prepare_cached(&format!("{SELECT} WHERE device = ?1"))?
                    .query_row(params![key], entry)
                    .optional()?;
                let answer = match found {
                    None => (Access::Unknown, false),
                    Some(e) if e.suspended => (Access::Suspended, false),
                    Some(e) if e.suspended_at(now) => {
                        tx.prepare_cached(
                            "UPDATE device_access SET suspended = 1 WHERE device = ?1",
                        )?
                        .execute(params![key])?;
                        (Access::Suspended, true)
                    }
                    Some(e) => {
                        tx.prepare_cached(
                            "UPDATE device_access SET last_seen = ?2 WHERE device = ?1",
                        )?
                        .execute(params![key, now])?;
                        (
                            Access::Allowed {
                                roles: e.roles,
                                apps: e.apps,
                            },
                            false,
                        )
                    }
                };
                tx.commit()?;
                Ok(answer)
            })
            .await?;
        if newly_suspended {
            self.publish(Change::Suspended(device.clone()));
        }
        Ok(access)
    }
}
