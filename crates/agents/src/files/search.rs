// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Search under a folder of a linked folder: names by a forgiving match,
//! or lines holding the query as plain text, without case. The walk goes
//! through the handles it opened, one folder at a time, never through a
//! link and never into version-control metadata. It is bounded: so many
//! entries, so deep, and so much text read in all; past a bound, what was
//! found so far is the answer. At most [`MAX_HITS`] hits are kept: the
//! first in the answer's order, whatever was found after them.
//!
//! The folder's link and grant are checked again on entering each folder
//! and before the answer: a search whose folder was revoked meanwhile
//! answers nothing.

use std::io::Read;

use cap_std::fs::Dir;
use harness_toolkit::files::lines::matching_lines;
use harness_toolkit::files::{Hit, Place, READ_MAX};

use super::walk::{dir_id, is_vcs, open_dir, open_file};

/// The most entries one search looks at.
pub const MAX_ENTRIES: usize = 100_000;
/// The deepest folder one search goes into, below where it starts.
pub const MAX_DEPTH: usize = 64;
/// The most text one search reads, over all its files.
pub const MAX_TEXT: u64 = 64 << 20;
/// The most hits one search answers.
pub const MAX_HITS: usize = 10_000;

/// A forgiving name match: every character of `query`, in order, without
/// case. More when the characters run together and start early; `None`
/// when they are not all there. The same match as the harness's memory
/// store, so results rank alike on both.
pub fn score(name: &str, query: &str) -> Option<u32> {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let mut at = 0;
    let (mut score, mut last): (u32, Option<usize>) = (0, None);
    for q in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let i = (at..name.len()).find(|&i| name[i] == q)?;
        score += if last == Some(i.wrapping_sub(1)) {
            8
        } else {
            1
        };
        if i == 0 {
            score += 4;
        }
        last = Some(i);
        at = i + 1;
    }
    Some(score)
}

fn join(dir: &str, name: &str) -> String {
    match dir.is_empty() {
        true => name.to_owned(),
        false => format!("{dir}/{name}"),
    }
}

struct Search<'a> {
    at: &'a Place,
    /// Whether the folder may still be read.
    still: &'a dyn Fn() -> bool,
    stopped: bool,
    query: &'a str,
    needle: String,
    text: bool,
    seen: usize,
    read: u64,
    ranked: Vec<(u32, Hit)>,
}

impl Search<'_> {
    fn spent(&self) -> bool {
        self.stopped || self.seen >= MAX_ENTRIES || self.read >= MAX_TEXT
    }

    /// Keep one hit. Past twice the cap, only the first [`MAX_HITS`] in the
    /// answer's order stay, so memory stays bounded and the answer is the
    /// same as if every hit had been kept.
    fn keep(&mut self, score: u32, hit: Hit) {
        self.ranked.push((score, hit));
        if self.ranked.len() >= 2 * MAX_HITS {
            order(&mut self.ranked);
            self.ranked.truncate(MAX_HITS);
        }
    }

    fn file(&mut self, dir: &Dir, name: &str, shown: String) {
        let Ok(Some(mut file)) = open_file(dir, name) else {
            return;
        };
        let size = file.metadata().map_or(u64::MAX, |m| m.len());
        if size > READ_MAX as u64 || self.read + size > MAX_TEXT {
            return;
        }
        let mut bytes = Vec::new();
        let limit = (READ_MAX as u64) + 1;
        if (&mut file).take(limit).read_to_end(&mut bytes).is_err() {
            return;
        }
        self.read += bytes.len() as u64;
        if bytes.len() > READ_MAX || bytes.contains(&0) {
            return;
        }
        let Ok(body) = String::from_utf8(bytes) else {
            return;
        };
        for (number, piece) in matching_lines(&body, &self.needle) {
            let line = Some((number, piece));
            let path = shown.clone();
            let hit = Hit {
                path,
                dir: false,
                line,
            };
            self.keep(0, hit);
        }
    }

    fn name(&mut self, name: &str, shown: String, dir: bool) {
        if let Some(score) = score(name, self.query) {
            let hit = Hit {
                path: shown,
                dir,
                line: None,
            };
            self.keep(score, hit);
        }
    }

    /// Everything in `dir`, named under `shown`, in name order.
    fn folder(&mut self, dir: &Dir, shown_dir: &str, depth: usize) {
        if self.spent() {
            return;
        }
        if !(self.still)() {
            self.stopped = true;
            return;
        }
        let Ok(entries) = dir.entries() else {
            return;
        };
        // No more names are read than the entries still to look at.
        let budget = MAX_ENTRIES.saturating_sub(self.seen);
        let mut names: Vec<(String, cap_std::fs::FileType)> = entries
            .take(budget)
            .filter_map(Result::ok)
            .filter_map(|e| Some((e.file_name().to_str()?.to_owned(), e.file_type().ok()?)))
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        // Counted as they are read, not as they are looked at, so the
        // names held at once by every open folder stay within the budget.
        self.seen += names.len();
        for (name, kind) in names {
            if self.stopped || self.read >= MAX_TEXT {
                return;
            }
            let named = Place {
                path: name.clone(),
                ..self.at.clone()
            };
            if kind.is_symlink() || named.in_vcs() {
                continue;
            }
            let path = join(shown_dir, &name);
            if kind.is_dir() {
                let Ok(inner) = open_dir(dir, &name) else {
                    continue;
                };
                if dir_id(&inner).is_ok_and(|id| is_vcs(dir, id)) {
                    continue;
                }
                if !self.text {
                    self.name(&name, path.clone(), true);
                }
                if depth < MAX_DEPTH {
                    self.folder(&inner, &path, depth + 1);
                }
            } else if self.text {
                if kind.is_file() {
                    self.file(dir, &name, path);
                }
            } else {
                self.name(&name, path, false);
            }
        }
    }
}

/// Best score first, then by path; equal ones keep their order.
fn order(ranked: &mut [(u32, Hit)]) {
    ranked.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.path.cmp(&y.path)));
}

/// Search the folder `dir`, which `at` names and which really is `real`
/// inside the linked folder, for `query` in names or (`text`) in lines.
/// Hits are named the way `at` was asked for. `None` when `still` says the
/// folder may no longer be read, on entering a folder or at the end.
pub fn search(
    dir: &Dir,
    at: &Place,
    real: &str,
    (query, text): (&str, bool),
    still: &dyn Fn() -> bool,
) -> Option<Vec<Hit>> {
    let mut s = Search {
        at,
        still,
        stopped: false,
        query,
        needle: query.to_lowercase(),
        text,
        seen: 0,
        read: 0,
        ranked: Vec::new(),
    };
    let asked = at.path.trim_matches('/');
    // A folder searched for its own name is a hit, as it was asked for.
    if let (false, Some(own)) = (text, real.rsplit('/').next().filter(|n| !n.is_empty())) {
        s.name(own, asked.to_owned(), true);
    }
    s.folder(dir, asked, 0);
    if s.stopped || !still() {
        return None;
    }
    let mut ranked = s.ranked;
    order(&mut ranked);
    ranked.truncate(MAX_HITS);
    Some(ranked.into_iter().map(|(_, h)| h).collect())
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
