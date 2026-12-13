// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A chat title as the model wrote it, made fit to show: a small model
//! asked for a title can answer with its turn header, a thinking block,
//! quotes, markdown or several lines. What is left is one short line, or
//! nothing, and nothing gives way to the quick title from the first prompt.

/// The longest title kept, in characters.
pub const MAX_TITLE_CHARS: usize = 80;

/// The title in `raw`, or an empty string when there is none.
pub fn clean(raw: &str) -> String {
    let text = without_thinking(raw);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !is_header(line))
        .unwrap_or_default();
    let line = line.strip_prefix("Title:").unwrap_or(line);
    let trimmed = line.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '*' | '#' | '`' | '“' | '”' | '.')
    });
    trimmed
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// `raw` with every thinking block taken out. A block never closed takes
/// the rest with it: what follows it is still thinking.
fn without_thinking(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(open) = rest.find("<think>") {
        out.push_str(&rest[..open]);
        match rest[open..].find("</think>") {
            Some(close) => rest = &rest[open + close + "</think>".len()..],
            None => return out,
        }
    }
    // A closing tag with no opening one: what came before it was thinking.
    match rest.rfind("</think>") {
        Some(close) => out.push_str(&rest[close + "</think>".len()..]),
        None => out.push_str(rest),
    }
    out
}

/// A chat template's turn header the model repeated, alone on its line.
fn is_header(line: &str) -> bool {
    let marks = |c: char| c == '<' || c == '>' || c == '|' || c == ':' || c.is_whitespace();
    let bare = line.trim_matches(marks);
    let bare = bare
        .strip_prefix("im_start")
        .unwrap_or(bare)
        .trim_matches(marks);
    matches!(
        bare.to_ascii_lowercase().as_str(),
        "assistant" | "model" | "title" | "thinking process"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_and_a_thinking_block_are_taken_out() {
        let raw = "assistant\n<think>\nThinking Process:\n\n1. Analyze\n</think>\n\nThree days in Lisbon\n";
        assert_eq!(clean(raw), "Three days in Lisbon");
        assert_eq!(clean("<|im_start|>assistant\nTrip plan"), "Trip plan");
    }

    #[test]
    fn a_reply_that_is_still_thinking_has_no_title() {
        let raw = "assistant\n<think>\nThinking Process:\n\n1.  **Analyze the Request:**\n";
        assert_eq!(clean(raw), "");
        assert_eq!(clean(""), "");
        assert_eq!(clean("\n\n"), "");
    }

    #[test]
    fn quotes_markdown_a_label_and_further_lines_go() {
        assert_eq!(clean("\"Lisbon in three days.\""), "Lisbon in three days");
        assert_eq!(
            clean("**Lisbon trip**\nA plan for three days"),
            "Lisbon trip"
        );
        assert_eq!(clean("Title: Weekend plans"), "Weekend plans");
        assert_eq!(clean("# Budget review"), "Budget review");
        assert_eq!(clean("reasoning\n</think>\nGarden ideas"), "Garden ideas");
    }

    #[test]
    fn a_long_title_is_cut_to_the_limit() {
        let long = "word ".repeat(40);
        let title = clean(&long);
        assert!(title.chars().count() <= MAX_TITLE_CHARS);
        assert!(!title.ends_with(' '));
    }
}
