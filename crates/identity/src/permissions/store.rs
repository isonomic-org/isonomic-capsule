// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the permissions service keeps in `registry.db`: linked folders,
//! kit switches, and the signed grants that stand for them. Everything is
//! read once, when the service opens; after that the database is only
//! written, so a grant check reads nothing from disk.
//!
//! Ids are never used twice: a folder is `folder-<n>` and a remembered
//! approval `approval-<n>`, from rows whose numbers only grow.

use std::collections::BTreeMap;
use std::path::Path;

use id_grants::SignedGrant;
use id_resource::ResourceId;
use isonomic_proto::agents::kits::{Effect, Scope, ScopeKind};
use isonomic_proto::permissions::{FolderAccess, KitState};
use rusqlite::{params, Connection};
use serde::{de::DeserializeOwned, Serialize};

use crate::resources::id_from;

/// One linked folder.
#[derive(Clone, Debug)]
pub struct Folder {
    pub n: i64,
    pub app: String,
    /// What the person and the model call it; unique within the app.
    pub name: String,
    /// The folder's resolved path.
    pub path: String,
    pub access: FolderAccess,
    pub resource: ResourceId,
}

impl Folder {
    /// The folder's id on the wire, and the scope id of its grants.
    pub fn id(&self) -> String {
        format!("folder-{}", self.n)
    }
}

/// One standing grant an app holds: the signed grant and what it means.
#[derive(Clone, Debug)]
pub struct Held {
    pub n: i64,
    pub app: String,
    pub effect: Effect,
    pub scope: Scope,
    pub ask_first: bool,
    /// Issued when a person chose "always" on an approval.
    pub remembered: bool,
    pub resource: ResourceId,
    pub grant: SignedGrant,
}

/// Kit switches, by app and kit. No entry means the person was never asked.
pub type Switches = BTreeMap<(String, String), KitState>;

/// A wire value as its one word (`read_write`, `modifies_data`).
pub fn word<T: Serialize>(value: &T) -> String {
    let value = serde_json::to_value(value).ok();
    let text = value.as_ref().and_then(|v| v.as_str());
    text.unwrap_or_default().to_string()
}

fn from_word<T: DeserializeOwned>(text: String) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(text)).ok()
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(db: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(db)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // `bookmark` is reserved: a build distributed through an app store
        // keeps a stored bookmark per folder there.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS id_folders (
                n INTEGER PRIMARY KEY AUTOINCREMENT,
                app TEXT NOT NULL,
                name TEXT NOT NULL,
                path TEXT NOT NULL,
                access TEXT NOT NULL,
                resource BLOB NOT NULL,
                bookmark BLOB
            );
            CREATE TABLE IF NOT EXISTS id_kit_switches (
                app TEXT NOT NULL,
                kit TEXT NOT NULL,
                state TEXT NOT NULL,
                PRIMARY KEY (app, kit)
            );
            CREATE TABLE IF NOT EXISTS id_kit_grants (
                n INTEGER PRIMARY KEY AUTOINCREMENT,
                app TEXT NOT NULL,
                effect TEXT NOT NULL,
                kind TEXT NOT NULL,
                scope TEXT NOT NULL,
                label TEXT NOT NULL,
                ask_first INTEGER NOT NULL,
                remembered INTEGER NOT NULL,
                resource BLOB NOT NULL,
                signed BLOB NOT NULL
            );",
        )?;
        Ok(Self { conn })
    }

    /// Everything kept, read once. A row this build cannot read (a grant
    /// that no longer decodes) is left out: what cannot be checked allows
    /// nothing.
    pub fn load(&self) -> rusqlite::Result<(Vec<Folder>, Vec<Held>, Switches)> {
        let mut folders = Vec::new();
        let mut query = self
            .conn
            .prepare("SELECT n, app, name, path, access, resource FROM id_folders ORDER BY n")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let access = from_word(row.get(4)?).unwrap_or(FolderAccess::Unrecognized);
            let Some(resource) = id_from(row.get(5)?) else {
                continue;
            };
            folders.push(Folder {
                n: row.get(0)?,
                app: row.get(1)?,
                name: row.get(2)?,
                path: row.get(3)?,
                access,
                resource,
            });
        }
        let mut held = Vec::new();
        let mut query = self.conn.prepare(
            "SELECT n, app, effect, kind, scope, label, ask_first, remembered, resource, signed
             FROM id_kit_grants ORDER BY n",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let effect: Option<Effect> = from_word(row.get(2)?);
            let kind: Option<ScopeKind> = from_word(row.get(3)?);
            let resource = id_from(row.get(8)?);
            let grant = SignedGrant::from_bytes(&row.get::<_, Vec<u8>>(9)?).ok();
            let (Some(effect), Some(kind), Some(resource), Some(grant)) =
                (effect, kind, resource, grant)
            else {
                continue;
            };
            held.push(Held {
                n: row.get(0)?,
                app: row.get(1)?,
                effect,
                scope: Scope {
                    kind,
                    id: row.get(4)?,
                    label: row.get(5)?,
                },
                ask_first: row.get(6)?,
                remembered: row.get(7)?,
                resource,
                grant,
            });
        }
        let mut switches = Switches::new();
        let mut query = self
            .conn
            .prepare("SELECT app, kit, state FROM id_kit_switches")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(state) = from_word(row.get(2)?) {
                switches.insert((row.get(0)?, row.get(1)?), state);
            }
        }
        Ok((folders, held, switches))
    }

    /// Record a folder; `folder.n` is set to its new number.
    pub fn add_folder(&self, folder: &mut Folder) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO id_folders (app, name, path, access, resource)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                folder.app,
                folder.name,
                folder.path,
                word(&folder.access),
                folder.resource.as_bytes().to_vec()
            ],
        )?;
        folder.n = self.conn.last_insert_rowid();
        Ok(())
    }

    pub fn set_access(&self, n: i64, access: FolderAccess) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE id_folders SET access = ?2 WHERE n = ?1",
            params![n, word(&access)],
        )?;
        Ok(())
    }

    pub fn remove_folder(&self, n: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM id_folders WHERE n = ?1", params![n])?;
        Ok(())
    }

    /// Record a grant; `held.n` is set to its new number.
    pub fn add_grant(&self, held: &mut Held) -> rusqlite::Result<()> {
        let signed = held
            .grant
            .to_bytes()
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(format!("{e:?}").into()))?;
        self.conn.execute(
            "INSERT INTO id_kit_grants
                (app, effect, kind, scope, label, ask_first, remembered, resource, signed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                held.app,
                word(&held.effect),
                word(&held.scope.kind),
                held.scope.id,
                held.scope.label,
                held.ask_first,
                held.remembered,
                held.resource.as_bytes().to_vec(),
                signed
            ],
        )?;
        held.n = self.conn.last_insert_rowid();
        Ok(())
    }

    pub fn remove_grants(&self, numbers: &[i64]) -> rusqlite::Result<()> {
        for n in numbers {
            self.conn
                .execute("DELETE FROM id_kit_grants WHERE n = ?1", params![n])?;
        }
        Ok(())
    }

    /// Record a kit's switch; `None` forgets that the person was asked.
    pub fn set_switch(
        &self,
        app: &str,
        kit: &str,
        state: Option<KitState>,
    ) -> rusqlite::Result<()> {
        match state {
            Some(state) => self.conn.execute(
                "INSERT INTO id_kit_switches (app, kit, state) VALUES (?1, ?2, ?3)
                 ON CONFLICT (app, kit) DO UPDATE SET state = ?3",
                params![app, kit, word(&state)],
            )?,
            None => self.conn.execute(
                "DELETE FROM id_kit_switches WHERE app = ?1 AND kit = ?2",
                params![app, kit],
            )?,
        };
        Ok(())
    }
}
