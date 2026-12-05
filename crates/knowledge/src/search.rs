// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Full-text search over the index: every word of the query must appear,
//! the last may be the start of a word, and a match in the title counts
//! more than one in the body.

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::store::io;
use crate::Error;

/// The most results one search returns.
pub const MAX_LIMIT: usize = 50;
/// Results when the caller names no limit.
pub const DEFAULT_LIMIT: usize = 10;
/// The most query words used.
const MAX_TERMS: usize = 16;

const OPEN: char = '\u{1}';
const CLOSE: char = '\u{2}';

/// One result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub id: String,
    pub title: String,
    pub revision: u64,
    pub updated_at: i64,
    /// Higher is better; only the order means anything.
    pub score: f64,
    /// A few words around the best match in the body, on one line.
    pub snippet: String,
    /// Byte ranges of `snippet` that matched, as `[start, end)`.
    pub highlights: Vec<[usize; 2]>,
}

/// The query as FTS5 syntax: each word quoted, so nothing the person types
/// is read as an operator.
pub(crate) fn match_expression(query: &str) -> Option<String> {
    let terms: Vec<&str> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .take(MAX_TERMS)
        .collect();
    let last = terms.len().checked_sub(1)?;
    Some(
        terms
            .iter()
            .enumerate()
            .map(|(i, t)| match i == last {
                true => format!("\"{t}\"*"),
                false => format!("\"{t}\""),
            })
            .collect::<Vec<_>>()
            .join(" "),
    )
}

pub(crate) fn search(
    db: &Connection,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<Hit>, Error> {
    let Some(expression) = match_expression(query) else {
        return Ok(Vec::new());
    };
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let mut stmt = db
        .prepare(
            "SELECT d.id, d.title, d.revision, d.updated_at,
                    bm25(docs_fts, 4.0, 1.0) AS rank,
                    snippet(docs_fts, 1, char(1), char(2), '…', 16)
             FROM docs_fts JOIN docs d ON d.id = docs_fts.id
             WHERE docs_fts MATCH ?1
             ORDER BY rank, d.updated_at DESC, d.id
             LIMIT ?2",
        )
        .map_err(io)?;
    let rows = stmt
        .query_map(params![expression, limit as i64], |r| {
            let (snippet, highlights) = marked(&r.get::<_, String>(5)?);
            Ok(Hit {
                id: r.get(0)?,
                title: r.get(1)?,
                revision: r.get::<_, i64>(2)? as u64,
                updated_at: r.get(3)?,
                score: -r.get::<_, f64>(4)?,
                snippet,
                highlights,
            })
        })
        .map_err(io)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io)?;
    Ok(rows)
}

/// Take the match markers out of a snippet, keeping where they were.
fn marked(raw: &str) -> (String, Vec<[usize; 2]>) {
    let mut text = String::with_capacity(raw.len());
    let mut ranges = Vec::new();
    let mut start = None;
    for c in raw.chars() {
        match c {
            OPEN => start = Some(text.len()),
            CLOSE => {
                if let Some(s) = start.take() {
                    ranges.push([s, text.len()]);
                }
            }
            '\n' | '\r' | '\t' => text.push(' '),
            c => text.push(c),
        }
    }
    (text, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_cannot_use_operators() {
        assert_eq!(match_expression("  "), None);
        assert_eq!(match_expression("-*()"), None);
        assert_eq!(
            match_expression("NEAR(a OR \"b\") inv*"),
            Some("\"NEAR\" \"a\" \"OR\" \"b\" \"inv\"*".into())
        );
    }

    #[test]
    fn markers_become_ranges() {
        let (text, ranges) = marked("a \u{1}bé\u{2} c\n\u{1}d\u{2}");
        assert_eq!(text, "a bé c d");
        assert_eq!(ranges, vec![[2, 5], [8, 9]]);
        assert_eq!(&text[2..5], "bé");
    }
}
