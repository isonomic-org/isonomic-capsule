// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The editor's document format, version 1 (`com.isonomic.editor`): a
//! title and a tree of blocks whose text is a list of marked runs. See
//! `docs/knowledge-base.md` for the format and why it is shaped this way.

use serde::{Deserialize, Serialize};

/// The value of every document's `format` field.
pub const FORMAT: &str = "com.isonomic.editor";
/// The one version this engine reads and writes.
pub const VERSION: u32 = 1;
/// The longest title, in characters.
pub const MAX_TITLE_CHARS: usize = 200;
/// The deepest nesting of quotes and lists.
pub const MAX_DEPTH: usize = 16;
/// The largest document, as stored.
pub const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub format: String,
    pub version: u32,
    pub title: String,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    /// A heading of level 1 to 6.
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    Paragraph {
        content: Vec<Inline>,
    },
    /// A list; each item is a list of blocks.
    List {
        ordered: bool,
        items: Vec<Vec<Block>>,
    },
    /// Preformatted text, with an optional language name.
    Code {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        text: String,
    },
    Quote {
        blocks: Vec<Block>,
    },
    /// A thematic break.
    Rule,
}

/// A run of text with the same marks and link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inline {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Mark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    Bold,
    Italic,
    Strike,
    Code,
}

impl Inline {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            marks: Vec::new(),
            link: None,
        }
    }

    pub fn marked(text: impl Into<String>, marks: &[Mark]) -> Self {
        Self {
            text: text.into(),
            marks: marks.to_vec(),
            link: None,
        }
    }
}

/// Why a document was refused. The message is plain words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Invalid(pub String);

impl Document {
    pub fn new(title: impl Into<String>, blocks: Vec<Block>) -> Self {
        Self {
            format: FORMAT.into(),
            version: VERSION,
            title: title.into(),
            blocks,
        }
    }

    /// Read a stored or sent document, refusing anything this version
    /// does not define.
    pub fn from_json(bytes: &[u8]) -> Result<Self, Invalid> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(Invalid("The document is larger than 1 MiB.".into()));
        }
        // serde's message can quote the input; only its place is kept.
        let doc: Document = serde_json::from_slice(bytes).map_err(|e| {
            Invalid(format!(
                "The document is not in the editor's format (line {}, column {}).",
                e.line(),
                e.column()
            ))
        })?;
        doc.normalized()
    }

    /// The stored form: pretty JSON, stable key order, a final newline.
    pub fn to_json(&self) -> Vec<u8> {
        let mut out = serde_json::to_vec_pretty(self).unwrap_or_default();
        out.push(b'\n');
        out
    }

    /// Check the rules and return the canonical form: marks sorted and
    /// unique, empty runs dropped, neighbouring runs that look the same
    /// joined, and the title trimmed.
    pub fn normalized(mut self) -> Result<Self, Invalid> {
        if self.format != FORMAT {
            return Err(Invalid(format!("The format must be `{FORMAT}`.")));
        }
        if self.version != VERSION {
            return Err(Invalid(format!(
                "Version {} of the editor's format is not known here; this engine reads version {VERSION}.",
                self.version
            )));
        }
        self.title = self.title.trim().to_owned();
        if self.title.is_empty() {
            return Err(Invalid("A document needs a title.".into()));
        }
        if self.title.chars().count() > MAX_TITLE_CHARS {
            return Err(Invalid(format!(
                "A title has at most {MAX_TITLE_CHARS} characters."
            )));
        }
        if self.title.chars().any(char::is_control) {
            return Err(Invalid("A title is one line of text.".into()));
        }
        normalize_blocks(&mut self.blocks, 0)?;
        if self.to_json().len() > MAX_DOCUMENT_BYTES {
            return Err(Invalid("The document is larger than 1 MiB.".into()));
        }
        Ok(self)
    }

    /// The document's words, for the search index: one line per block.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        plain_blocks(&self.blocks, &mut out);
        out
    }
}

fn normalize_blocks(blocks: &mut Vec<Block>, depth: usize) -> Result<(), Invalid> {
    if depth > MAX_DEPTH {
        return Err(Invalid(format!(
            "Quotes and lists nest at most {MAX_DEPTH} deep."
        )));
    }
    for block in blocks.iter_mut() {
        match block {
            Block::Heading { level, content } => {
                if !(1..=6).contains(level) {
                    return Err(Invalid("A heading's level is 1 to 6.".into()));
                }
                // A heading is one line.
                for run in content.iter_mut() {
                    run.text = run.text.replace('\n', " ");
                }
                normalize_inlines(content)?;
            }
            Block::Paragraph { content } => {
                normalize_inlines(content)?;
                trim_breaks(content);
            }
            Block::List { items, .. } => {
                for item in items {
                    normalize_blocks(item, depth + 1)?;
                }
            }
            Block::Code { language, text } => {
                text.truncate(text.trim_end_matches('\n').len());
                if let Some(l) = language {
                    *l = l.trim().to_owned();
                    if l.chars().any(|c| c.is_whitespace() || c == '`') {
                        return Err(Invalid(
                            "A code block's language is one word without backticks.".into(),
                        ));
                    }
                }
                if language.as_deref() == Some("") {
                    *language = None;
                }
            }
            Block::Quote { blocks } => normalize_blocks(blocks, depth + 1)?,
            Block::Rule => {}
        }
    }
    // Nothing in Markdown stands for an empty paragraph or list.
    blocks.retain(|b| match b {
        Block::Paragraph { content } => !content.is_empty(),
        Block::List { items, .. } => !items.is_empty(),
        _ => true,
    });
    Ok(())
}

/// A paragraph neither starts nor ends with a line break.
fn trim_breaks(runs: &mut Vec<Inline>) {
    if let Some(first) = runs.first_mut() {
        first.text = first.text.trim_start_matches('\n').to_owned();
    }
    if let Some(last) = runs.last_mut() {
        last.text.truncate(last.text.trim_end_matches('\n').len());
    }
    runs.retain(|r| !r.text.is_empty());
}

fn normalize_inlines(runs: &mut Vec<Inline>) -> Result<(), Invalid> {
    let mut out: Vec<Inline> = Vec::with_capacity(runs.len());
    for mut run in runs.drain(..) {
        run.marks.sort();
        run.marks.dedup();
        if let Some(link) = &run.link {
            if link.is_empty() || link.chars().any(char::is_control) {
                return Err(Invalid("A link is one line of text.".into()));
            }
        }
        if run.text.is_empty() {
            continue;
        }
        if run.marks.contains(&Mark::Code) && run.text.contains('\n') {
            return Err(Invalid("Inline code is one line of text.".into()));
        }
        match out.last_mut() {
            Some(last) if last.marks == run.marks && last.link == run.link => {
                last.text.push_str(&run.text)
            }
            _ => out.push(run),
        }
    }
    *runs = out;
    Ok(())
}

fn plain_blocks(blocks: &[Block], out: &mut String) {
    for block in blocks {
        match block {
            Block::Heading { content, .. } | Block::Paragraph { content } => {
                for run in content {
                    out.push_str(&run.text);
                }
                out.push('\n');
            }
            Block::List { items, .. } => {
                for item in items {
                    plain_blocks(item, out);
                }
            }
            Block::Code { text, .. } => {
                out.push_str(text);
                out.push('\n');
            }
            Block::Quote { blocks } => plain_blocks(blocks, out),
            Block::Rule => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_are_made_canonical() {
        let doc = Document::new(
            "  Notes ",
            vec![Block::Paragraph {
                content: vec![
                    Inline::marked("a", &[Mark::Italic, Mark::Bold, Mark::Bold]),
                    Inline::marked("b", &[Mark::Bold, Mark::Italic]),
                    Inline::plain(""),
                    Inline::plain("c"),
                ],
            }],
        )
        .normalized()
        .unwrap();
        assert_eq!(doc.title, "Notes");
        assert_eq!(
            doc.blocks,
            vec![Block::Paragraph {
                content: vec![
                    Inline::marked("ab", &[Mark::Bold, Mark::Italic]),
                    Inline::plain("c")
                ]
            }]
        );
    }

    #[test]
    fn what_the_format_does_not_define_is_refused() {
        let wrong_version =
            br#"{"format":"com.isonomic.editor","version":2,"title":"t","blocks":[]}"#;
        assert!(Document::from_json(wrong_version).is_err());
        let unknown_block = br#"{"format":"com.isonomic.editor","version":1,"title":"t","blocks":[{"type":"table"}]}"#;
        assert!(Document::from_json(unknown_block).is_err());
        let no_title = br#"{"format":"com.isonomic.editor","version":1,"title":" ","blocks":[]}"#;
        assert!(Document::from_json(no_title).is_err());
        let level = Document::new(
            "t",
            vec![Block::Heading {
                level: 7,
                content: vec![],
            }],
        );
        assert!(level.normalized().is_err());
        let mut deep = vec![Block::Rule];
        for _ in 0..=MAX_DEPTH + 1 {
            deep = vec![Block::Quote { blocks: deep }];
        }
        assert!(Document::new("t", deep).normalized().is_err());
    }

    #[test]
    fn the_stored_form_reads_back() {
        let doc = Document::new(
            "t",
            vec![Block::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
            }],
        );
        assert_eq!(Document::from_json(&doc.to_json()).unwrap(), doc);
    }
}
