// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The book of what remote models used, per app, project and model,
//! kept in `remote-usage.json` in the engine's own folder.
//!
//! - **Written whole after every reply,** off the async workers (on a
//!   blocking thread when there is a runtime): to a temporary file only
//!   the person can read, flushed to disk, then renamed into place and the
//!   folder flushed, so a reader never sees half of it. Each write writes
//!   the totals as they are when it runs, so a late write never puts back
//!   older numbers.
//! - **A book that cannot be parsed** is moved aside, to
//!   `remote-usage.json.bad-<seconds>` (`-2`, `-3`, ... after it when
//!   that name is taken), and a new one is started. One that
//!   cannot be read at all, or moved, is left as it is; usage then counts
//!   in memory for that run.
//! - **Only ids and numbers** are in it, never a key.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::remote_usage::{Spent, UsageKey};

/// The file the book is kept in, in the engine's own folder.
pub const USAGE_FILE: &str = "remote-usage.json";

/// One line of the book: an app, a project, a model, and what it used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageEntry {
    #[serde(flatten)]
    pub key: UsageKey,
    /// The remote model's id, `<provider id>/<its own id>`.
    pub model: String,
    /// How many replies were counted.
    pub replies: u64,
    #[serde(flatten)]
    pub spent: Spent,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    version: u32,
    usage: Vec<UsageEntry>,
}

type Totals = BTreeMap<(UsageKey, String), (u64, Spent)>;

/// Remote usage per app, project and model.
#[derive(Default)]
pub struct UsageBook {
    /// Where it is kept; `None` keeps it in memory only.
    path: Option<PathBuf>,
    totals: Mutex<Totals>,
    /// Held while the file is written, so writes never interleave.
    writing: Mutex<()>,
}

fn log(text: &str) {
    capsule_core::log::line(&format!("remote usage: {text}"));
}

impl UsageBook {
    /// The book kept in `dir`.
    pub fn open(dir: &Path) -> Self {
        let path = dir.join(USAGE_FILE);
        let file = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<File>(&bytes) {
                Ok(file) => file,
                Err(e) => {
                    let seconds = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    let aside = free_name(dir, &format!("{USAGE_FILE}.bad-{seconds}"));
                    if let Err(moved) = std::fs::rename(&path, &aside) {
                        log(&format!("{USAGE_FILE} could not be parsed ({e}) or moved aside ({moved}); it is left as it is"));
                        return Self::default();
                    }
                    log(&format!("{USAGE_FILE} could not be parsed ({e}); moved aside, a new book is started"));
                    File::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => File::default(),
            Err(e) => {
                log(&format!(
                    "{USAGE_FILE} could not be read, so it is left as it is: {e}"
                ));
                return Self::default();
            }
        };
        let totals = file
            .usage
            .into_iter()
            .map(|e| ((e.key, e.model), (e.replies, e.spent)))
            .collect();
        Self {
            path: Some(path),
            totals: Mutex::new(totals),
            writing: Mutex::default(),
        }
    }

    fn totals(&self) -> std::sync::MutexGuard<'_, Totals> {
        self.totals.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Add one reply on `model` to `key`, and write the book.
    pub fn record(book: &Arc<Self>, key: &UsageKey, model: &str, spent: Spent) {
        {
            let mut totals = book.totals();
            let entry = totals.entry((key.clone(), model.to_string())).or_default();
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.plus(spent);
        }
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                let book = Arc::clone(book);
                drop(runtime.spawn_blocking(move || book.flush()));
            }
            Err(_) => book.flush(),
        }
    }

    /// Write the book now, as it is.
    pub fn flush(&self) {
        let Some(path) = &self.path else { return };
        let _writing = self.writing.lock().unwrap_or_else(|p| p.into_inner());
        let file = File {
            version: 1,
            usage: entries(&self.totals()),
        };
        if let Err(e) = save(path, &file) {
            log(&format!("not saved: {e}"));
        }
    }

    /// Every line of the book.
    pub fn entries(&self) -> Vec<UsageEntry> {
        entries(&self.totals())
    }

    /// What `key` used on every remote model, added up.
    pub fn total(&self, key: &UsageKey) -> Spent {
        let totals = self.totals();
        let mine = totals.iter().filter(|((k, _), _)| k == key);
        mine.fold(Spent::default(), |sum, (_, (_, spent))| sum.plus(*spent))
    }
}

/// Write `file` whole to `path`: a temporary file only the person can read,
/// flushed, renamed into place, and the folder flushed. Once renamed it is
/// saved: a folder that cannot be flushed is only logged, so an error
/// always means that `path` holds what it held before.
pub(crate) fn save<T: Serialize>(path: &Path, file: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(file).map_err(std::io::Error::other)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(&tmp)?;
    out.write_all(&bytes)?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    if let Err(e) = std::fs::File::open(dir).and_then(|dir| dir.sync_all()) {
        log(&format!("{}: folder not flushed: {e}", path.display()));
    }
    Ok(())
}

/// `name` in `dir`, or the first of `name-2`, `name-3`, ... not taken.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    (2u32..)
        .map(|n| dir.join(format!("{name}-{n}")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

fn entries(totals: &Totals) -> Vec<UsageEntry> {
    let line =
        |((key, model), (replies, spent)): (&(UsageKey, String), &(u64, Spent))| UsageEntry {
            key: key.clone(),
            model: model.clone(),
            replies: *replies,
            spent: *spent,
        };
    totals.iter().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As root the folder can be read all the same, and this shows less.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_flushed_is_not_a_failed_save() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(dir.path(), mode).unwrap();
        };
        let path = dir.path().join("kept.json");
        mode(0o300);
        let saved = save(&path, &"new");
        mode(0o700);
        saved.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"new\"");
    }

    #[test]
    fn the_book_adds_up_per_app_project_and_model_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let book = Arc::new(UsageBook::open(dir.path()));
        let notes = UsageKey::app("com.isonomic.notes");
        let trip = notes.clone().with_project("trip");
        let one = Spent {
            input_tokens: 10,
            output_tokens: 4,
            ..Spent::default()
        };
        UsageBook::record(&book, &notes, "example/small", one);
        UsageBook::record(&book, &notes, "example/small", one);
        UsageBook::record(&book, &trip, "example/small", one);
        assert_eq!(book.total(&notes).input_tokens, 20);
        assert_eq!(book.total(&trip).output_tokens, 4);

        let again = UsageBook::open(dir.path());
        assert_eq!(again.entries(), book.entries());
        let first = &again.entries()[0];
        assert_eq!((first.replies, first.spent.output_tokens), (2, 8));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(dir.path().join(USAGE_FILE)).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_book_that_cannot_be_parsed_is_moved_aside_and_a_new_one_started() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(USAGE_FILE), "not json").unwrap();
        let book = Arc::new(UsageBook::open(dir.path()));
        assert!(book.entries().is_empty());
        UsageBook::record(&book, &UsageKey::app("a"), "p/m", Spent::default());

        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        let aside: Vec<_> = names
            .iter()
            .filter(|n| n.starts_with(&format!("{USAGE_FILE}.bad-")))
            .collect();
        assert_eq!(aside.len(), 1, "{names:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join(aside[0])).unwrap(),
            "not json"
        );
        assert_eq!(UsageBook::open(dir.path()).entries().len(), 1);
    }

    #[test]
    fn a_second_unparsable_book_never_replaces_the_first_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let taken = format!("{USAGE_FILE}.bad-7");
        std::fs::write(dir.path().join(&taken), "first").unwrap();
        assert_eq!(
            free_name(dir.path(), &taken),
            dir.path().join(format!("{taken}-2"))
        );
        std::fs::write(dir.path().join(format!("{taken}-2")), "second").unwrap();
        assert_eq!(
            free_name(dir.path(), &taken),
            dir.path().join(format!("{taken}-3"))
        );
        let free = format!("{USAGE_FILE}.bad-8");
        assert_eq!(free_name(dir.path(), &free), dir.path().join(&free));

        // Two in a row, whatever the clock says: both kept.
        for body in ["one", "two"] {
            std::fs::write(dir.path().join(USAGE_FILE), body).unwrap();
            drop(UsageBook::open(dir.path()));
            std::fs::remove_file(dir.path().join(USAGE_FILE)).ok();
        }
        let mut aside: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap().to_str().unwrap() != USAGE_FILE)
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        aside.sort();
        assert_eq!(aside, ["first", "one", "second", "two"]);
    }
}
