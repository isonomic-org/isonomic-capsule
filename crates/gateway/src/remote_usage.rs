// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What remote models used, as their providers reported it, kept per app
//! and project.
//!
//! - **A reply's usage** is read from the provider's own stream into a
//!   [`UsageTap`]: input, output, reasoning and cached input tokens, each
//!   as last reported (a provider may report a figure more than once).
//! - **The book** ([`UsageBook`]) adds each reply's usage to its app,
//!   project and model, and is written whole to `remote-usage.json` in the
//!   engine's own folder after every reply: renamed into place, so a
//!   reader never sees half of it. A reply that ends early (stopped,
//!   failed, or cut by the switch) counts what the provider reported up to
//!   then.
//! - **A key is never in it:** only ids and numbers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use isonomic_model_protocol::Usage;
use isonomic_proto::auth::Caller;
use isonomic_provider::ChatStream;
use serde::{Deserialize, Serialize};

/// The file the book is kept in, in the engine's own folder.
pub const USAGE_FILE: &str = "remote-usage.json";

/// What the window's own calls are metered to.
pub const SHELL_APP: &str = "shell";

/// Who a reply is metered to: an app and, when the caller names one, a
/// project of that app.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UsageKey {
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl UsageKey {
    /// The app `app`, no project.
    pub fn app(app: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            project: None,
        }
    }

    /// The caller's app: its id, or [`SHELL_APP`] for the window.
    pub fn of(caller: Caller<'_>) -> Self {
        match caller {
            Caller::Shell => Self::app(SHELL_APP),
            Caller::App { id, .. } => Self::app(id),
        }
    }

    /// The same app, for `project`.
    pub fn with_project(mut self, project: impl Into<String>) -> Self {
        self.project = Some(project.into());
        self
    }
}

/// Tokens, as a provider reported them for one reply or as added up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
}

impl Spent {
    fn plus(self, other: Spent) -> Spent {
        Spent {
            input_tokens: self.input_tokens.saturating_add(other.input_tokens),
            output_tokens: self.output_tokens.saturating_add(other.output_tokens),
            reasoning_tokens: self.reasoning_tokens.saturating_add(other.reasoning_tokens),
            cached_input_tokens: self
                .cached_input_tokens
                .saturating_add(other.cached_input_tokens),
        }
    }
}

/// One reply's usage, filled in while its stream is read. Empty for a
/// local model, and for a provider that reported none.
#[derive(Debug, Clone, Default)]
pub struct UsageTap(Arc<Mutex<Option<Usage>>>);

impl UsageTap {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Usage>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Take in a figure the provider reported: each one replaces what it
    /// reported for the same count before.
    pub(crate) fn report(&self, usage: &Usage) {
        let mut held = self.lock();
        let into = held.get_or_insert_with(Usage::default);
        into.input_tokens = usage.input_tokens.or(into.input_tokens);
        into.output_tokens = usage.output_tokens.or(into.output_tokens);
        into.cached_input_tokens = usage.cached_input_tokens.or(into.cached_input_tokens);
        into.reasoning_tokens = usage.reasoning_tokens.or(into.reasoning_tokens);
    }

    /// What the provider reported so far; `None` when it reported nothing.
    pub fn spent(&self) -> Option<Spent> {
        let held = *self.lock();
        held.map(|u| Spent {
            input_tokens: u.input_tokens.unwrap_or(0),
            output_tokens: u.output_tokens.unwrap_or(0),
            reasoning_tokens: u.reasoning_tokens.unwrap_or(0),
            cached_input_tokens: u.cached_input_tokens.unwrap_or(0),
        })
    }
}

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
}

impl UsageBook {
    /// The book kept in `dir`. One that cannot be read is logged and left
    /// as it is on disk; usage is then counted in memory for this run.
    pub fn open(dir: &Path) -> Self {
        let path = dir.join(USAGE_FILE);
        let read = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<File>(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
            Err(e) => Err(e.to_string()),
        };
        let file = match read {
            Ok(file) => file,
            Err(e) => {
                let line = format!(
                    "remote usage: {USAGE_FILE} could not be read, so it is left as it is: {e}"
                );
                capsule_core::log::line(&line);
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
        }
    }

    fn totals(&self) -> std::sync::MutexGuard<'_, Totals> {
        self.totals.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Add one reply on `model` to `key`, and write the book.
    pub fn record(&self, key: &UsageKey, model: &str, spent: Spent) {
        let mut totals = self.totals();
        let entry = totals.entry((key.clone(), model.to_string())).or_default();
        entry.0 = entry.0.saturating_add(1);
        entry.1 = entry.1.plus(spent);
        if let Err(e) = self.save(&totals) {
            capsule_core::log::line(&format!("remote usage: not saved: {e}"));
        }
    }

    fn save(&self, totals: &Totals) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let file = File {
            version: 1,
            usage: entries(totals),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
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

/// Records a reply when it is dropped, however it ended.
struct Meter {
    book: Arc<UsageBook>,
    key: UsageKey,
    model: String,
    tap: UsageTap,
}

impl Drop for Meter {
    fn drop(&mut self) {
        let spent = self.tap.spent().unwrap_or_default();
        self.book.record(&self.key, &self.model, spent);
    }
}

/// `stream`, recorded in `book` under `key` once it is dropped.
pub(crate) fn metered(
    stream: ChatStream,
    tap: UsageTap,
    book: Arc<UsageBook>,
    key: UsageKey,
    model: String,
) -> ChatStream {
    let meter = Meter {
        book,
        key,
        model,
        tap,
    };
    Box::pin(futures_util::stream::unfold(
        (stream, meter),
        |(mut stream, meter)| async move {
            let item = stream.next().await?;
            Some((item, (stream, meter)))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: Option<u64>, output: Option<u64>) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            ..Usage::default()
        }
    }

    #[test]
    fn a_later_figure_replaces_an_earlier_one_and_a_missing_one_keeps_it() {
        let tap = UsageTap::default();
        assert_eq!(tap.spent(), None);
        tap.report(&usage(Some(3), Some(1)));
        tap.report(&usage(None, Some(9)));
        let spent = tap.spent().unwrap();
        assert_eq!((spent.input_tokens, spent.output_tokens), (3, 9));
    }

    #[test]
    fn the_book_adds_up_per_app_project_and_model_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let book = UsageBook::open(dir.path());
        let notes = UsageKey::app("com.isonomic.notes");
        let trip = notes.clone().with_project("trip");
        let one = Spent {
            input_tokens: 10,
            output_tokens: 4,
            ..Spent::default()
        };
        book.record(&notes, "example/small", one);
        book.record(&notes, "example/small", one);
        book.record(&trip, "example/small", one);
        assert_eq!(book.total(&notes).input_tokens, 20);
        assert_eq!(book.total(&trip).output_tokens, 4);

        let again = UsageBook::open(dir.path());
        assert_eq!(again.entries(), book.entries());
        let first = &again.entries()[0];
        assert_eq!((first.replies, first.spent.output_tokens), (2, 8));
    }

    #[test]
    fn an_unreadable_book_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(USAGE_FILE), "not json").unwrap();
        let book = UsageBook::open(dir.path());
        book.record(&UsageKey::app("a"), "p/m", Spent::default());
        let kept = std::fs::read_to_string(dir.path().join(USAGE_FILE)).unwrap();
        assert_eq!(kept, "not json");
        assert_eq!(book.entries().len(), 1);
    }
}
