// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Markdown shadow: what it looks like, and that reading it back gives
//! the document it was made from.

use knowledge::import::import;
use knowledge::markdown::render;
use knowledge::{Block, Document, Inline, Mark};

fn p(runs: Vec<Inline>) -> Block {
    Block::Paragraph { content: runs }
}

fn t(text: &str) -> Inline {
    Inline::plain(text)
}

fn linked(text: &str, link: &str, marks: &[Mark]) -> Inline {
    Inline {
        link: Some(link.into()),
        ..Inline::marked(text, marks)
    }
}

/// A document that uses every block and mark.
fn sample() -> Document {
    Document::new(
        "Release checklist",
        vec![
            Block::Heading {
                level: 1,
                content: vec![t("Before the release")],
            },
            p(vec![
                t("Run "),
                Inline::marked("cargo test", &[Mark::Code]),
                t(" and read the "),
                Inline::marked("whole", &[Mark::Bold]),
                t(" log, "),
                Inline::marked("twice", &[Mark::Bold, Mark::Italic]),
                t(". See "),
                linked("the notes", "https://example.com/notes", &[]),
                t("."),
            ]),
            Block::List {
                ordered: true,
                items: vec![
                    vec![p(vec![t("Tag the commit")])],
                    vec![p(vec![
                        t("Write the "),
                        Inline::marked("change log", &[Mark::Italic]),
                    ])],
                ],
            },
            Block::List {
                ordered: false,
                items: vec![
                    vec![
                        p(vec![t("A loose item")]),
                        Block::Code {
                            language: Some("sh".into()),
                            text: "make release\n\nmake check".into(),
                        },
                    ],
                    vec![
                        p(vec![t("with a nested list")]),
                        Block::List {
                            ordered: false,
                            items: vec![vec![p(vec![t("inner")])]],
                        },
                    ],
                ],
            },
            Block::Quote {
                blocks: vec![
                    p(vec![
                        t("Quoted, "),
                        Inline::marked("struck", &[Mark::Strike]),
                    ]),
                    Block::Quote {
                        blocks: vec![p(vec![t("and quoted again")])],
                    },
                ],
            },
            Block::Rule,
            p(vec![t("Line one\nline two")]),
            Block::Code {
                language: None,
                text: "```\nfenced inside\n```".into(),
            },
        ],
    )
    .normalized()
    .unwrap()
}

#[test]
fn a_document_reads_back_as_itself() {
    let doc = sample();
    let text = render(&doc);
    assert_eq!(import(&text, None).unwrap(), doc, "shadow:\n{text}");
}

#[test]
fn the_shadow_is_plain_markdown() {
    let text = render(&sample());
    let expected = "---
title: Release checklist
---

# Before the release

Run `cargo test` and read the **whole** log, ***twice***. See [the notes](https://example.com/notes).

1. Tag the commit
2. Write the *change log*

- A loose item

  ```sh
  make release

  make check
  ```

- with a nested list

  - inner

> Quoted, ~~struck~~
>
> > and quoted again

---

Line one\\
line two

````
```
fenced inside
```
````
";
    assert_eq!(text, expected);
}

#[test]
fn rendering_is_stable() {
    let once = render(&sample());
    let twice = render(&import(&once, None).unwrap());
    assert_eq!(once, twice);
}

#[test]
fn markup_characters_in_text_stay_text() {
    let tricky = [
        "# not a heading",
        "- not a list",
        "1. not a list",
        "2) not a list",
        "+ plus",
        "=== not a rule",
        "> not a quote",
        "*stars* and _underscores_ and `ticks`",
        "[not](a link) <b>no html</b> &amp; ~~no strike~~",
        "back\\slash at the end\\",
        "50 * 3 = 150",
    ];
    for text in tricky {
        let doc = Document::new("t", vec![p(vec![t(text)])])
            .normalized()
            .unwrap();
        let back = import(&render(&doc), None).unwrap();
        assert_eq!(back, doc, "{text:?} came back as {:?}", back.blocks);
    }
    let heading = Document::new(
        "t",
        vec![Block::Heading {
            level: 2,
            content: vec![t("C# and F# ##")],
        }],
    );
    assert_eq!(import(&render(&heading), None).unwrap(), heading);
}

#[test]
fn spaces_at_the_edge_of_a_mark_stay_outside_it() {
    let doc = Document::new(
        "t",
        vec![p(vec![
            t("a"),
            Inline::marked(" bold ", &[Mark::Bold]),
            t("b"),
            Inline::marked("x ", &[Mark::Italic]),
            Inline::marked("y", &[Mark::Italic, Mark::Bold]),
        ])],
    )
    .normalized()
    .unwrap();
    let text = render(&doc);
    assert!(text.contains("a **bold** b*x **y***"), "{text}");
    // The spaces come back unmarked: the canonical form of the same words.
    let back = import(&text, None).unwrap();
    assert_eq!(render(&back), text);
    assert_eq!(
        back.blocks,
        vec![p(vec![
            t("a "),
            Inline::marked("bold", &[Mark::Bold]),
            t(" b"),
            Inline::marked("x ", &[Mark::Italic]),
            Inline::marked("y", &[Mark::Bold, Mark::Italic]),
        ])]
    );
}

#[test]
fn links_and_code_spans_that_need_quoting() {
    let doc = Document::new(
        "t",
        vec![p(vec![
            linked("space", "https://example.com/a b(c)", &[]),
            t(" "),
            linked("bold link", "https://example.com/", &[Mark::Bold]),
            t(" "),
            Inline::marked("a`b", &[Mark::Code]),
            t(" "),
            Inline::marked("`edge`", &[Mark::Code]),
        ])],
    )
    .normalized()
    .unwrap();
    let text = render(&doc);
    assert!(
        text.contains("[space](<https://example.com/a b(c)>)"),
        "{text}"
    );
    assert!(
        text.contains("[**bold link**](https://example.com/)"),
        "{text}"
    );
    assert!(
        text.contains("``a`b``") && text.contains("`` `edge` ``"),
        "{text}"
    );
    assert_eq!(import(&text, None).unwrap(), doc);
}

#[test]
fn two_lists_in_a_row_stay_two() {
    let list = |ordered| Block::List {
        ordered,
        items: vec![vec![p(vec![t("x")])]],
    };
    let doc = Document::new("t", vec![list(false), list(false), list(true), list(true)]);
    let text = render(&doc);
    assert!(text.contains("- x\n\n* x\n\n1. x\n\n1) x"), "{text}");
    assert_eq!(import(&text, None).unwrap(), doc);
}

#[test]
fn markdown_from_elsewhere_is_read_as_well_as_it_can_be() {
    let text = "# Meeting notes\n\nSome *text*\nwrapped.\n\n    indented code\n\n<div>raw</div>\n\n![a chart](chart.png)\n\n* [ ] task\n";
    let doc = import(text, None).unwrap();
    assert_eq!(doc.title, "Meeting notes", "a leading heading names it");
    assert_eq!(
        doc.blocks,
        vec![
            p(vec![
                t("Some "),
                Inline::marked("text", &[Mark::Italic]),
                t(" wrapped.")
            ]),
            Block::Code {
                language: None,
                text: "indented code".into()
            },
            p(vec![t("<div>raw</div>")]),
            p(vec![linked("a chart", "chart.png", &[])]),
            Block::List {
                ordered: false,
                items: vec![vec![p(vec![t("[ ] task")])]],
            },
        ]
    );
    assert_eq!(import("just words", None).unwrap().title, "Untitled");
    assert_eq!(import("just words", Some("Kept")).unwrap().title, "Kept");
    let quoted = "---\ntitle: \"Quoted: title\"\nother: x\n---\nbody\n";
    assert_eq!(import(quoted, None).unwrap().title, "Quoted: title");
    // An unclosed front matter is body text.
    assert_eq!(import("---\ntitle: x\n", None).unwrap().title, "Untitled");
}
