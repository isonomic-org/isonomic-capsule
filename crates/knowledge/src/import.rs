// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Markdown read back into the editor's format: an edited shadow, or a
//! Markdown file put in the knowledge folder. What the format has no block
//! for (raw HTML, tables) becomes plain text; an image becomes its alt text
//! linked to the image.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::doc::{Block, Document, Inline, Invalid, Mark};

/// The title a Markdown file gives itself: its front matter's `title`.
pub fn front_matter_title(markdown: &str) -> Option<String> {
    split_front_matter(markdown).0
}

/// Read `markdown` into a document. The title is the front matter's;
/// failing that `fallback`; failing that a leading level-1 heading, which
/// is then taken out of the body; failing that "Untitled".
pub fn import(markdown: &str, fallback: Option<&str>) -> Result<Document, Invalid> {
    let (title, body) = split_front_matter(markdown);
    let mut blocks = parse(body);
    let title = match title.or_else(|| fallback.map(str::to_owned)) {
        Some(t) if !t.trim().is_empty() => t,
        _ => match blocks.first() {
            Some(Block::Heading { level: 1, content }) => {
                let text: String = content.iter().map(|r| r.text.as_str()).collect();
                blocks.remove(0);
                text
            }
            _ => "Untitled".into(),
        },
    };
    let title: String = title
        .trim()
        .chars()
        .take(crate::doc::MAX_TITLE_CHARS)
        .collect();
    Document::new(title, blocks).normalized()
}

/// The front matter's title, and the text after the front matter.
fn split_front_matter(markdown: &str) -> (Option<String>, &str) {
    let text = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (None, text);
    };
    let mut title = None;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        let line = line.trim_end_matches(['\n', '\r']);
        if line == "---" {
            return (title, &rest[offset..]);
        }
        if let Some(value) = line.strip_prefix("title:") {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            title = Some(value.to_owned());
        }
    }
    // No closing line: not front matter after all.
    (None, text)
}

enum Frame {
    /// The body, a quote or a list item.
    Blocks(Vec<Block>),
    Quote(Vec<Block>),
    Item(Vec<Block>),
    List {
        ordered: bool,
        items: Vec<Vec<Block>>,
    },
    /// A paragraph or heading being filled; `implicit` for a tight list
    /// item's text, which has no paragraph of its own.
    Text {
        heading: Option<u8>,
        runs: Vec<Inline>,
        implicit: bool,
    },
    Code {
        language: Option<String>,
        text: String,
    },
    Html(String),
}

#[derive(Default)]
struct Builder {
    stack: Vec<Frame>,
    bold: usize,
    italic: usize,
    strike: usize,
    link: Option<String>,
}

impl Builder {
    fn marks(&self, code: bool) -> Vec<Mark> {
        let mut marks = Vec::new();
        for (on, mark) in [
            (self.bold > 0, Mark::Bold),
            (self.italic > 0, Mark::Italic),
            (self.strike > 0, Mark::Strike),
            (code, Mark::Code),
        ] {
            if on {
                marks.push(mark);
            }
        }
        marks
    }

    fn close_implicit(&mut self) {
        if matches!(self.stack.last(), Some(Frame::Text { implicit: true, .. })) {
            self.end_text();
        }
    }

    fn push_block(&mut self, block: Block) {
        self.close_implicit();
        match self.stack.last_mut() {
            Some(Frame::Blocks(b) | Frame::Quote(b) | Frame::Item(b)) => b.push(block),
            // A block directly in a list (never from the parser) gets an item.
            Some(Frame::List { items, .. }) => items.push(vec![block]),
            _ => {}
        }
    }

    fn end_text(&mut self) {
        if let Some(Frame::Text { heading, runs, .. }) = self.stack.pop() {
            self.push_block(match heading {
                Some(level) => Block::Heading {
                    level,
                    content: runs,
                },
                None => Block::Paragraph { content: runs },
            });
        }
    }

    fn text(&mut self, text: &str, code: bool) {
        match self.stack.last_mut() {
            Some(Frame::Code { text: t, .. } | Frame::Html(t)) => return t.push_str(text),
            Some(Frame::Text { .. }) => {}
            _ => self.stack.push(Frame::Text {
                heading: None,
                runs: Vec::new(),
                implicit: true,
            }),
        }
        let run = Inline {
            text: text.to_owned(),
            marks: self.marks(code),
            link: self.link.clone(),
        };
        if let Some(Frame::Text { runs, .. }) = self.stack.last_mut() {
            runs.push(run);
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                self.close_implicit();
                self.stack.push(Frame::Text {
                    heading: None,
                    runs: Vec::new(),
                    implicit: false,
                });
            }
            Tag::Heading { level, .. } => {
                self.close_implicit();
                self.stack.push(Frame::Text {
                    heading: Some(level as u8),
                    runs: Vec::new(),
                    implicit: false,
                });
            }
            Tag::BlockQuote(_) => {
                self.close_implicit();
                self.stack.push(Frame::Quote(Vec::new()));
            }
            Tag::CodeBlock(kind) => {
                self.close_implicit();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().map(str::to_owned)
                    }
                    CodeBlockKind::Indented => None,
                };
                self.stack.push(Frame::Code {
                    language,
                    text: String::new(),
                });
            }
            Tag::HtmlBlock => {
                self.close_implicit();
                self.stack.push(Frame::Html(String::new()));
            }
            Tag::List(start) => {
                self.close_implicit();
                self.stack.push(Frame::List {
                    ordered: start.is_some(),
                    items: Vec::new(),
                });
            }
            Tag::Item => {
                self.close_implicit();
                self.stack.push(Frame::Item(Vec::new()));
            }
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.link = Some(dest_url.to_string()).filter(|d| !d.is_empty());
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.end_text(),
            TagEnd::BlockQuote(_) => {
                self.close_implicit();
                if let Some(Frame::Quote(blocks)) = self.stack.pop() {
                    self.push_block(Block::Quote { blocks });
                }
            }
            TagEnd::CodeBlock => {
                if let Some(Frame::Code { language, text }) = self.stack.pop() {
                    self.push_block(Block::Code { language, text });
                }
            }
            TagEnd::HtmlBlock => {
                if let Some(Frame::Html(text)) = self.stack.pop() {
                    let text = text.trim_end().to_owned();
                    self.push_block(Block::Paragraph {
                        content: vec![Inline::plain(text)],
                    });
                }
            }
            TagEnd::List(_) => {
                self.close_implicit();
                if let Some(Frame::List { ordered, items }) = self.stack.pop() {
                    self.push_block(Block::List { ordered, items });
                }
            }
            TagEnd::Item => {
                self.close_implicit();
                if let Some(Frame::Item(blocks)) = self.stack.pop() {
                    if let Some(Frame::List { items, .. }) = self.stack.last_mut() {
                        items.push(blocks);
                    }
                }
            }
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link | TagEnd::Image => self.link = None,
            _ => {}
        }
    }
}

fn parse(body: &str) -> Vec<Block> {
    let mut b = Builder {
        stack: vec![Frame::Blocks(Vec::new())],
        ..Builder::default()
    };
    for event in Parser::new_ext(body, Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(tag) => b.start(tag),
            Event::End(tag) => b.end(tag),
            Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) => b.text(&t, false),
            Event::InlineMath(t) | Event::DisplayMath(t) => b.text(&t, false),
            Event::Code(t) => b.text(&t, true),
            Event::SoftBreak => b.text(" ", false),
            Event::HardBreak => b.text("\n", false),
            Event::Rule => b.push_block(Block::Rule),
            _ => {}
        }
    }
    b.close_implicit();
    // Unclosed frames cannot happen with a well-formed event stream; fold
    // any that remain into their parents all the same.
    while b.stack.len() > 1 {
        match b.stack.last() {
            Some(Frame::Text { .. }) => b.end_text(),
            Some(Frame::Quote(_)) => b.end(TagEnd::BlockQuote(None)),
            Some(Frame::Code { .. }) => b.end(TagEnd::CodeBlock),
            Some(Frame::Html(_)) => b.end(TagEnd::HtmlBlock),
            Some(Frame::List { ordered, .. }) => {
                let ordered = *ordered;
                b.end(TagEnd::List(ordered))
            }
            Some(Frame::Item(_)) => b.end(TagEnd::Item),
            _ => break,
        }
    }
    match b.stack.pop() {
        Some(Frame::Blocks(blocks)) => blocks,
        _ => Vec::new(),
    }
}
