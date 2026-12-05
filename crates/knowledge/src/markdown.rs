// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Markdown shadow: a document written as CommonMark (with `~~`
//! strike-through), the title in a front matter block. The output is
//! canonical, so rendering what was read from a rendering gives the same
//! bytes.

use crate::doc::{Block, Document, Inline, Mark};

/// The whole shadow file.
pub fn render(doc: &Document) -> String {
    let mut out = format!("---\ntitle: {}\n---\n", doc.title);
    let lines = blocks(&doc.blocks);
    if !lines.is_empty() {
        out.push('\n');
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

fn blocks(list: &[Block]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Two lists of the same kind in a row would read back as one, so the
    // second uses the other marker.
    let mut last_list: Option<(bool, bool)> = None;
    for block in list {
        if !out.is_empty() {
            out.push(String::new());
        }
        let mut list_kind = None;
        match block {
            Block::Heading { level, content } => {
                let text = inlines(content, true).replace('\n', " ");
                let hashes = "#".repeat(usize::from(*level));
                out.push(match text.is_empty() {
                    true => hashes,
                    false => format!("{hashes} {text}"),
                });
            }
            Block::Paragraph { content } => out.extend(lines_of(&inlines(content, false))),
            Block::List { ordered, items } => {
                let alternate = last_list == Some((*ordered, false));
                list_kind = Some((*ordered, alternate));
                let loose = items.iter().any(|item| item.len() > 1);
                for (n, item) in items.iter().enumerate() {
                    if n > 0 && loose {
                        out.push(String::new());
                    }
                    let marker = match (ordered, alternate) {
                        (true, false) => format!("{}. ", n + 1),
                        (true, true) => format!("{}) ", n + 1),
                        (false, false) => "- ".into(),
                        (false, true) => "* ".into(),
                    };
                    let pad = " ".repeat(marker.len());
                    let inner = blocks(item);
                    if inner.is_empty() {
                        out.push(marker.trim_end().to_owned());
                    }
                    for (i, line) in inner.into_iter().enumerate() {
                        out.push(match (i, line.is_empty()) {
                            (0, _) => format!("{marker}{line}").trim_end().to_owned(),
                            (_, true) => line,
                            _ => format!("{pad}{line}"),
                        });
                    }
                }
            }
            Block::Code { language, text } => {
                let fence = "`".repeat(longest_run(text, '`').max(2) + 1);
                out.push(format!("{fence}{}", language.as_deref().unwrap_or("")));
                if !text.is_empty() {
                    out.extend(text.split('\n').map(str::to_owned));
                }
                out.push(fence);
            }
            Block::Quote { blocks: inner } => {
                let inner = blocks(inner);
                if inner.is_empty() {
                    out.push(">".into());
                }
                out.extend(inner.into_iter().map(|line| match line.is_empty() {
                    true => ">".to_owned(),
                    false => format!("> {line}"),
                }));
            }
            Block::Rule => out.push("---".into()),
        }
        last_list = list_kind;
    }
    out
}

fn lines_of(text: &str) -> Vec<String> {
    text.split('\n').map(str::to_owned).collect()
}

fn longest_run(text: &str, c: char) -> usize {
    let (mut best, mut now) = (0, 0);
    for ch in text.chars() {
        now = if ch == c { now + 1 } else { 0 };
        best = best.max(now);
    }
    best
}

/// Marks that open and close as delimiters, outermost first.
const DELIMITED: [Mark; 3] = [Mark::Strike, Mark::Bold, Mark::Italic];

fn delimiter(mark: Mark) -> &'static str {
    match mark {
        Mark::Strike => "~~",
        Mark::Bold => "**",
        Mark::Italic => "*",
        Mark::Code => "",
    }
}

/// One piece to write: text with the marks and link it sits in.
struct Piece<'a> {
    text: &'a str,
    marks: Vec<Mark>,
    link: Option<&'a str>,
    code: bool,
}

/// Split each run's edge whitespace off, giving it only the marks it
/// shares with its neighbour, so no delimiter ever touches a space.
fn pieces(runs: &[Inline]) -> Vec<Piece<'_>> {
    let delimited = |r: &Inline| -> Vec<Mark> {
        r.marks
            .iter()
            .copied()
            .filter(|m| *m != Mark::Code)
            .collect()
    };
    // The marks and link an edge space keeps: those it shares with the
    // neighbouring run.
    let shared = |a: &Inline, b: Option<&Inline>| -> (Vec<Mark>, bool) {
        match b {
            Some(b) => (
                delimited(a)
                    .into_iter()
                    .filter(|m| b.marks.contains(m))
                    .collect(),
                a.link == b.link,
            ),
            None => (Vec::new(), false),
        }
    };
    let mut out = Vec::new();
    for (i, run) in runs.iter().enumerate() {
        let code = run.marks.contains(&Mark::Code);
        let link = run.link.as_deref();
        if code || delimited(run).is_empty() {
            out.push(Piece {
                text: &run.text,
                marks: delimited(run),
                link,
                code,
            });
            continue;
        }
        let core = run.text.trim();
        let lead = &run.text[..run.text.len() - run.text.trim_start().len()];
        let trail = &run.text[run.text.trim_end().len()..];
        let before = i.checked_sub(1).and_then(|p| runs.get(p));
        let (marks, keep) = shared(run, before);
        if !lead.is_empty() {
            out.push(Piece {
                text: lead,
                marks,
                link: if keep { link } else { None },
                code: false,
            });
        }
        if !core.is_empty() {
            out.push(Piece {
                text: core,
                marks: delimited(run),
                link,
                code: false,
            });
        }
        let (marks, keep) = shared(run, runs.get(i + 1));
        if !trail.is_empty() {
            out.push(Piece {
                text: trail,
                marks,
                link: if keep { link } else { None },
                code: false,
            });
        }
    }
    out
}

/// The runs as Markdown. A newline becomes a hard break.
fn inlines(runs: &[Inline], heading: bool) -> String {
    let mut out = String::new();
    let mut open: Vec<Mark> = Vec::new();
    let mut link: Option<&str> = None;
    let mut line_start = true;
    let close_all = |out: &mut String, open: &mut Vec<Mark>| {
        while let Some(m) = open.pop() {
            out.push_str(delimiter(m));
        }
    };
    for piece in pieces(runs) {
        if piece.link != link {
            close_all(&mut out, &mut open);
            if let Some(dest) = link.take() {
                out.push_str(&format!("]({})", destination(dest)));
            }
            if let Some(dest) = piece.link {
                out.push('[');
                link = Some(dest);
            }
        }
        let keep = open.iter().take_while(|m| piece.marks.contains(m)).count();
        while open.len() > keep {
            if let Some(m) = open.pop() {
                out.push_str(delimiter(m));
            }
        }
        for m in DELIMITED {
            if piece.marks.contains(&m) && !open.contains(&m) {
                out.push_str(delimiter(m));
                open.push(m);
            }
        }
        if piece.code {
            out.push_str(&code_span(piece.text));
            line_start = false;
        } else {
            escape(piece.text, heading, &mut line_start, &mut out);
        }
    }
    close_all(&mut out, &mut open);
    if let Some(dest) = link {
        out.push_str(&format!("]({})", destination(dest)));
    }
    out
}

fn code_span(text: &str) -> String {
    let fence = "`".repeat(longest_run(text, '`') + 1);
    let pad = text.starts_with('`')
        || text.ends_with('`')
        || (text.starts_with(' ') && text.ends_with(' ') && !text.trim().is_empty());
    match pad {
        true => format!("{fence} {text} {fence}"),
        false => format!("{fence}{text}{fence}"),
    }
}

fn destination(dest: &str) -> String {
    let plain = !dest
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '\\'));
    match plain {
        true => dest.to_owned(),
        false => {
            let mut out = String::from("<");
            for c in dest.chars() {
                if matches!(c, '<' | '>' | '\\') {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('>');
            out
        }
    }
}

/// Text with every character Markdown would read as markup escaped.
fn escape(text: &str, heading: bool, line_start: &mut bool, out: &mut String) {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            out.push_str("\\\n");
            *line_start = true;
            i += 1;
            continue;
        }
        if *line_start {
            *line_start = false;
            if matches!(c, '#' | '-' | '+' | '=') {
                out.push('\\');
                out.push(c);
                i += 1;
                continue;
            }
            if c.is_ascii_digit() {
                let digits = chars[i..].iter().take_while(|d| d.is_ascii_digit()).count();
                out.extend(&chars[i..i + digits]);
                i += digits;
                if let Some(&next @ ('.' | ')')) = chars.get(i) {
                    out.push('\\');
                    out.push(next);
                    i += 1;
                }
                continue;
            }
        }
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~' | '&'
        ) || (heading && c == '#')
        {
            out.push('\\');
        }
        out.push(c);
        i += 1;
    }
}
