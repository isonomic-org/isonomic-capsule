// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Projects on SQLite, in the registry database beside the sessions. Every
//! change is one transaction that also moves the project's revision, and
//! every read and change is scoped to the owner app: another app's project
//! is not found.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use harness_core::AppId;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::model::{
    self, Author, Detail, FileSummary, MemoryNote, Project, ProjectError, ProjectFile, MAX_FILES,
    MAX_NOTES,
};

/// What `update` changes; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub name: Option<String>,
    pub instructions: Option<String>,
    pub archived: Option<bool>,
}

pub struct ProjectStore {
    conn: Mutex<Connection>,
}

fn not_found(what: &str) -> ProjectError {
    ProjectError::NotFound(format!("no such {what}"))
}

/// `project-<n>` → `n`.
fn number(id: &str) -> Result<i64, ProjectError> {
    if !model::is_project_id(id) {
        return Err(not_found("project"));
    }
    id["project-".len()..]
        .parse()
        .map_err(|_| not_found("project"))
}

const PROJECT_COLUMNS: &str =
    "id, app, name, instructions, revision, archived, created_at, updated_at";

fn project_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: format!("project-{}", row.get::<_, i64>(0)?),
        app: AppId::from(row.get::<_, String>(1)?.as_str()),
        name: row.get(2)?,
        instructions: row.get(3)?,
        revision: row.get(4)?,
        archived: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

impl ProjectStore {
    /// The store in the database at `path`.
    pub fn open(path: &Path) -> Result<Self, ProjectError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        Self::init(Connection::open(path)?)
    }

    /// An in-memory store (tests).
    pub fn in_memory() -> Result<Self, ProjectError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, ProjectError> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // AUTOINCREMENT: a deleted project's id is never minted again, so
        // its preset's versions never meet a newer project's.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS projects (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                app TEXT NOT NULL,
                name TEXT NOT NULL,
                instructions TEXT NOT NULL,
                revision INTEGER NOT NULL,
                archived INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS projects_by_app ON projects (app);
            CREATE TABLE IF NOT EXISTS project_files (
                project INTEGER NOT NULL,
                name TEXT NOT NULL,
                text TEXT NOT NULL,
                added_at INTEGER NOT NULL,
                PRIMARY KEY (project, name)
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS project_memory (
                project INTEGER NOT NULL,
                key TEXT NOT NULL,
                text TEXT NOT NULL,
                author TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (project, key)
            ) WITHOUT ROWID;",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Run `f` in one transaction on the app's project `id`, then move its
    /// revision. Nothing is written when `f` fails.
    fn change<T>(
        &self,
        app: &AppId,
        id: &str,
        now: i64,
        f: impl FnOnce(&Transaction<'_>, i64) -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        let n = number(id)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let owned: Option<i64> = tx
            .query_row(
                "SELECT id FROM projects WHERE id = ?1 AND app = ?2",
                params![n, app.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        owned.ok_or_else(|| not_found("project"))?;
        let out = f(&tx, n)?;
        tx.execute(
            "UPDATE projects SET revision = revision + 1, updated_at = ?2 WHERE id = ?1",
            params![n, now],
        )?;
        tx.commit()?;
        Ok(out)
    }

    pub fn create(
        &self,
        app: &AppId,
        name: &str,
        instructions: &str,
        now: i64,
    ) -> Result<Project, ProjectError> {
        let (name, instructions) = (model::name(name)?, model::instructions(instructions)?);
        let conn = self.lock();
        conn.execute(
            "INSERT INTO projects (app, name, instructions, revision, archived, created_at, updated_at)
             VALUES (?1, ?2, ?3, 1, 0, ?4, ?4)",
            params![app.as_str(), name, instructions, now],
        )?;
        let n = conn.last_insert_rowid();
        drop(conn);
        self.project(app, &format!("project-{n}"))
    }

    /// Projects, oldest first: one app's, or every app's for `None`.
    pub fn list(
        &self,
        app: Option<&AppId>,
        archived: Option<bool>,
    ) -> Result<Vec<Project>, ProjectError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM projects
             WHERE (?1 IS NULL OR app = ?1) AND (?2 IS NULL OR archived = ?2)
             ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![app.map(|a| a.as_str()), archived], project_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn project(&self, app: &AppId, id: &str) -> Result<Project, ProjectError> {
        let n = number(id)?;
        self.lock()
            .query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1 AND app = ?2"),
                params![n, app.as_str()],
                project_row,
            )
            .optional()?
            .ok_or_else(|| not_found("project"))
    }

    /// The project with its files and memory.
    pub fn detail(&self, app: &AppId, id: &str) -> Result<Detail, ProjectError> {
        let project = self.project(app, id)?;
        let n = number(id)?;
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT name, text, added_at FROM project_files WHERE project = ?1 ORDER BY name",
        )?;
        let files = stmt
            .query_map([n], |r| {
                Ok(ProjectFile {
                    name: r.get(0)?,
                    text: r.get(1)?,
                    added_at: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let memory = memory_of(&conn, n)?;
        Ok(Detail {
            project,
            files,
            memory,
        })
    }

    pub fn update(
        &self,
        app: &AppId,
        id: &str,
        changes: &Changes,
        now: i64,
    ) -> Result<Project, ProjectError> {
        let name = changes.name.as_deref().map(model::name).transpose()?;
        let instructions = changes
            .instructions
            .as_deref()
            .map(model::instructions)
            .transpose()?;
        self.change(app, id, now, |tx, n| {
            tx.execute(
                "UPDATE projects SET name = COALESCE(?2, name),
                    instructions = COALESCE(?3, instructions),
                    archived = COALESCE(?4, archived)
                 WHERE id = ?1",
                params![n, name, instructions, changes.archived],
            )?;
            Ok(())
        })?;
        self.project(app, id)
    }

    /// Delete the project, its files and its memory.
    pub fn delete(&self, app: &AppId, id: &str) -> Result<(), ProjectError> {
        let n = number(id)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let gone = tx.execute(
            "DELETE FROM projects WHERE id = ?1 AND app = ?2",
            params![n, app.as_str()],
        )?;
        if gone == 0 {
            return Err(not_found("project"));
        }
        tx.execute("DELETE FROM project_files WHERE project = ?1", [n])?;
        tx.execute("DELETE FROM project_memory WHERE project = ?1", [n])?;
        tx.commit()?;
        Ok(())
    }

    /// Add a file, or replace the one with the same name.
    pub fn put_file(
        &self,
        app: &AppId,
        id: &str,
        name: &str,
        text: &str,
        now: i64,
    ) -> Result<FileSummary, ProjectError> {
        let name = model::file_name(name)?;
        model::file_text(text)?;
        self.change(app, id, now, |tx, n| {
            let (count, exists): (usize, bool) = tx.query_row(
                "SELECT COUNT(*), COALESCE(SUM(name = ?2), 0) > 0 FROM project_files WHERE project = ?1",
                params![n, name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if !exists && count >= MAX_FILES {
                return Err(ProjectError::TooLarge(format!(
                    "a project holds at most {MAX_FILES} files"
                )));
            }
            tx.execute(
                "INSERT OR REPLACE INTO project_files (project, name, text, added_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![n, name, text, now],
            )?;
            Ok(FileSummary {
                name: name.clone(),
                bytes: text.len() as u64,
                added_at: now,
            })
        })
    }

    pub fn file(&self, app: &AppId, id: &str, name: &str) -> Result<ProjectFile, ProjectError> {
        self.project(app, id)?;
        self.lock()
            .query_row(
                "SELECT name, text, added_at FROM project_files WHERE project = ?1 AND name = ?2",
                params![number(id)?, name.trim()],
                |r| {
                    Ok(ProjectFile {
                        name: r.get(0)?,
                        text: r.get(1)?,
                        added_at: r.get(2)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| not_found("file"))
    }

    pub fn remove_file(
        &self,
        app: &AppId,
        id: &str,
        name: &str,
        now: i64,
    ) -> Result<(), ProjectError> {
        self.change(app, id, now, |tx, n| {
            let gone = tx.execute(
                "DELETE FROM project_files WHERE project = ?1 AND name = ?2",
                params![n, name.trim()],
            )?;
            (gone > 0).then_some(()).ok_or_else(|| not_found("file"))
        })
    }

    /// Add a note, or replace the one with the same key.
    pub fn put_note(
        &self,
        app: &AppId,
        id: &str,
        key: &str,
        text: &str,
        by: Author,
        now: i64,
    ) -> Result<MemoryNote, ProjectError> {
        let (key, text) = (model::key(key)?, model::note(text)?);
        self.change(app, id, now, |tx, n| {
            let (count, exists): (usize, bool) = tx.query_row(
                "SELECT COUNT(*), COALESCE(SUM(key = ?2), 0) > 0 FROM project_memory WHERE project = ?1",
                params![n, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if !exists && count >= MAX_NOTES {
                return Err(ProjectError::TooLarge(format!(
                    "a project's memory holds at most {MAX_NOTES} notes; forget one first"
                )));
            }
            tx.execute(
                "INSERT OR REPLACE INTO project_memory (project, key, text, author, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![n, key, text, by.as_str(), now],
            )?;
            Ok(MemoryNote {
                key: key.clone(),
                text: text.clone(),
                by,
                updated_at: now,
            })
        })
    }

    pub fn remove_note(
        &self,
        app: &AppId,
        id: &str,
        key: &str,
        now: i64,
    ) -> Result<(), ProjectError> {
        self.change(app, id, now, |tx, n| {
            let gone = tx.execute(
                "DELETE FROM project_memory WHERE project = ?1 AND key = ?2",
                params![n, key.trim()],
            )?;
            (gone > 0).then_some(()).ok_or_else(|| not_found("note"))
        })
    }

    /// The project's memory, newest first.
    pub fn memory(&self, app: &AppId, id: &str) -> Result<Vec<MemoryNote>, ProjectError> {
        self.project(app, id)?;
        memory_of(&self.lock(), number(id)?)
    }
}

fn memory_of(conn: &Connection, n: i64) -> Result<Vec<MemoryNote>, ProjectError> {
    let mut stmt = conn.prepare(
        "SELECT key, text, author, updated_at FROM project_memory
         WHERE project = ?1 ORDER BY updated_at DESC, key",
    )?;
    let rows = stmt.query_map([n], |r| {
        Ok(MemoryNote {
            key: r.get(0)?,
            text: r.get(1)?,
            by: Author::parse(&r.get::<_, String>(2)?),
            updated_at: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
