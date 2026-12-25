// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What remote models used, as their providers reported it, kept per app
//! and project.
//!
//! - **A reply's usage** is read from the provider's own stream into a
//!   [`UsageTap`]: input, output, reasoning and cached input tokens, each
//!   as last reported (a provider may report a figure more than once).
//! - **The book** ([`UsageBook`], in `usage_book.rs`) adds each reply's
//!   usage to its app, project and model. A reply that ends early
//!   (stopped, failed, or cut by the switch) counts what the provider
//!   reported up to then.
//! - **A key is never in it:** only ids and numbers.

use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use isonomic_model_protocol::Usage;
use isonomic_proto::auth::Caller;
use isonomic_proto::models::StreamRequest;
use isonomic_provider::ChatStream;
use serde::{Deserialize, Serialize};

pub use crate::usage_book::{UsageBook, UsageEntry, USAGE_FILE};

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

    /// The caller's app: its id, or [`SHELL_APP`] for the window. Another of
    /// the person's devices is counted under its own name, never the window's.
    pub fn of(caller: Caller<'_>) -> Self {
        match caller {
            Caller::Shell => Self::app(SHELL_APP),
            Caller::App { id, .. } => Self::app(id),
            Caller::Remote { device, .. } => Self::app(format!("device:{device}")),
        }
    }

    /// The caller's app, within the request's `project` when it names one.
    pub fn of_request(caller: Caller<'_>, request: &StreamRequest) -> Self {
        match &request.project {
            Some(project) => Self::of(caller).with_project(project.clone()),
            None => Self::of(caller),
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
    pub(crate) fn plus(self, other: Spent) -> Spent {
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
        UsageBook::record(&self.book, &self.key, &self.model, spent);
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
}
