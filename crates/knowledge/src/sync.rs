// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Keeping each document's two files and its index row in agreement.
//!
//! The editor file is the truth. The shadow is rewritten from it after
//! every save. A shadow edited from outside (an agent, the person in a text
//! editor) is read back into the editor's format and saved as the next
//! revision. When both files changed since the engine last looked, the
//! editor file wins and the edited shadow is kept beside it as
//! `<id>.conflict.md`. A Markdown file dropped into the folder becomes a
//! new document.

use std::collections::BTreeSet;

use crate::doc::Document;
use crate::store::{remove, sha, stamp, write_atomic, Row, Store};
use crate::{import, markdown, Change, ChangeKind, Error};

/// What one pass found and did, by document id.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    /// New documents made from Markdown files put in the folder.
    pub imported: Vec<String>,
    /// Documents saved from an edited shadow.
    pub from_shadow: Vec<String>,
    /// Documents whose editor file changed outside the engine, reindexed
    /// with a fresh shadow.
    pub from_editor: Vec<String>,
    /// Shadows written again because they were missing.
    pub restored: Vec<String>,
    /// Both files changed, or the shadow could not be read back: the
    /// editor file won, the shadow was kept as `<id>.conflict.md`.
    pub conflicts: Vec<String>,
    /// Documents whose editor file was deleted, so they were removed.
    pub removed: Vec<String>,
    /// Editor files that do not read as the editor's format, and dropped-in
    /// Markdown files (by name) it cannot hold; left alone.
    pub damaged: Vec<String>,
}

pub(crate) struct Pass<'a> {
    pub store: &'a mut Store,
    pub now: i64,
    /// Hash every file, not only those whose stamp moved.
    pub force: bool,
    pub report: SyncReport,
    pub changes: Vec<Change>,
}

impl Pass<'_> {
    /// Look at every document.
    pub fn all(&mut self) -> Result<(), Error> {
        let rows = self.store.rows()?;
        let (editors, markdown) = self.store.scan()?;
        let known: BTreeSet<String> = rows
            .iter()
            .map(|r| r.id.clone())
            .chain(editors.iter().cloned())
            .collect();
        for id in &known {
            self.one(id)?;
        }
        for stem in markdown.iter().filter(|s| !known.contains(*s)) {
            self.stray(stem)?;
        }
        Ok(())
    }

    /// Bring one document into agreement. Returns its row, if it exists.
    pub fn one(&mut self, id: &str) -> Result<Option<Row>, Error> {
        let row = self.store.row(id)?;
        let editor_path = self.store.editor_path(id);
        let shadow_path = self.store.shadow_path(id);
        let Some(editor_stamp) = stamp(&editor_path) else {
            if row.is_some() {
                remove(&shadow_path)?;
                self.store.delete_row(id)?;
                self.report.removed.push(id.to_owned());
                self.changes.push(Change {
                    id: id.to_owned(),
                    revision: row.map(|r| r.revision).unwrap_or(0),
                    kind: ChangeKind::Deleted,
                });
            }
            return Ok(None);
        };
        let shadow_stamp = stamp(&shadow_path);

        let editor_moved = row
            .as_ref()
            .is_none_or(|r| self.force || r.doc_stamp != editor_stamp);
        let editor_bytes = match editor_moved {
            true => Some(std::fs::read(&editor_path).map_err(crate::store::io)?),
            false => None,
        };
        let editor_changed = match (&row, &editor_bytes) {
            (None, _) => true,
            (Some(r), Some(bytes)) => r.doc_sha != sha(bytes),
            (Some(_), None) => false,
        };

        let shadow_moved = match (&row, &shadow_stamp) {
            (Some(r), Some(s)) => self.force || &r.shadow_stamp != s,
            _ => false,
        };
        let shadow_bytes = match shadow_moved {
            true => Some(std::fs::read(&shadow_path).map_err(crate::store::io)?),
            false => None,
        };
        let shadow_changed = match (&row, &shadow_bytes) {
            (Some(r), Some(bytes)) => r.shadow_sha != sha(bytes),
            _ => false,
        };

        if editor_changed {
            let bytes = match editor_bytes {
                Some(b) => b,
                None => std::fs::read(&editor_path).map_err(crate::store::io)?,
            };
            let Ok(doc) = Document::from_json(&bytes) else {
                self.report.damaged.push(id.to_owned());
                return Ok(row);
            };
            if shadow_changed {
                // A crash between the two writes leaves a shadow that is
                // already this document's: no conflict then.
                let fresh = markdown::render(&doc);
                if shadow_bytes.as_deref() != Some(fresh.as_bytes()) {
                    let copy = self.store.conflict_path(id);
                    std::fs::rename(&shadow_path, &copy).map_err(crate::store::io)?;
                    self.report.conflicts.push(id.to_owned());
                }
            }
            let saved = self.save(id, &doc, row.as_ref())?;
            self.report.from_editor.push(id.to_owned());
            return Ok(Some(saved));
        }
        let Some(row) = row else { return Ok(None) };

        if editor_moved {
            self.store.put_doc_stamp(id, &editor_stamp)?;
        }
        if shadow_changed {
            let text = String::from_utf8_lossy(shadow_bytes.as_deref().unwrap_or_default());
            let current = self.load(id)?;
            let Ok(doc) = import::import(&text, Some(&current.title)) else {
                // A shadow the format cannot hold (nested too deep, too
                // large) is kept aside and written again from the editor.
                std::fs::rename(&shadow_path, self.store.conflict_path(id))
                    .map_err(crate::store::io)?;
                let text = markdown::render(&current);
                write_atomic(&shadow_path, text.as_bytes())?;
                let s = stamp(&shadow_path).unwrap_or_default();
                self.store.put_shadow(id, &sha(text.as_bytes()), &s)?;
                self.report.conflicts.push(id.to_owned());
                return self.store.row(id);
            };
            if doc == current {
                // Only the Markdown's spelling changed; keep the file.
                let s = shadow_stamp.unwrap_or_default();
                self.store.put_shadow(id, &sha(text.as_bytes()), &s)?;
                return self.store.row(id);
            }
            let saved = self.save(id, &doc, Some(&row))?;
            self.report.from_shadow.push(id.to_owned());
            return Ok(Some(saved));
        }
        match shadow_stamp {
            None => {
                let doc = self.load(id)?;
                let text = markdown::render(&doc);
                write_atomic(&shadow_path, text.as_bytes())?;
                let s = stamp(&shadow_path).unwrap_or_default();
                self.store.put_shadow(id, &sha(text.as_bytes()), &s)?;
                self.report.restored.push(id.to_owned());
            }
            Some(s) if shadow_moved => self.store.put_shadow(id, &row.shadow_sha, &s)?,
            Some(_) => {}
        }
        self.store.row(id)
    }

    /// A Markdown file with no document: make it one, under a new id.
    fn stray(&mut self, stem: &str) -> Result<(), Error> {
        let path = self
            .store
            .docs
            .join(format!("{stem}{}", crate::store::SHADOW_EXT));
        let bytes = std::fs::read(&path).map_err(crate::store::io)?;
        let text = String::from_utf8_lossy(&bytes);
        let Ok(mut doc) = import::import(&text, None) else {
            // Left where it is, and reported on every pass until fixed.
            self.report.damaged.push(stem.to_owned());
            return Ok(());
        };
        if import::front_matter_title(&text).is_none() && doc.title == "Untitled" {
            if let Ok(named) = Document::new(stem, doc.blocks.clone()).normalized() {
                doc = named;
            }
        }
        let id = crate::store::new_id()?;
        self.save(&id, &doc, None)?;
        remove(&path)?;
        self.report.imported.push(id);
        Ok(())
    }

    pub fn load(&self, id: &str) -> Result<Document, Error> {
        let bytes = std::fs::read(self.store.editor_path(id)).map_err(crate::store::io)?;
        Document::from_json(&bytes).map_err(|e| Error::Invalid(e.0))
    }

    /// Write both files, then the index; the change is announced by the
    /// caller once the index has it.
    pub fn save(&mut self, id: &str, doc: &Document, prev: Option<&Row>) -> Result<Row, Error> {
        let editor = doc.to_json();
        let shadow = markdown::render(doc);
        let editor_path = self.store.editor_path(id);
        let shadow_path = self.store.shadow_path(id);
        write_atomic(&editor_path, &editor)?;
        write_atomic(&shadow_path, shadow.as_bytes())?;
        let row = Row {
            id: id.to_owned(),
            title: doc.title.clone(),
            revision: prev.map(|r| r.revision + 1).unwrap_or(1),
            updated_at: self.now,
            doc_sha: sha(&editor),
            doc_stamp: stamp(&editor_path).unwrap_or_default(),
            shadow_sha: sha(shadow.as_bytes()),
            shadow_stamp: stamp(&shadow_path).unwrap_or_default(),
        };
        self.store.put_row(&row, doc)?;
        self.changes.push(Change {
            id: id.to_owned(),
            revision: row.revision,
            kind: ChangeKind::Saved,
        });
        Ok(row)
    }
}
