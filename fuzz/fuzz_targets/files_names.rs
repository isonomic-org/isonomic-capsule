// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The files kit's names: the protected-name folding, the protected-path
//! check, and the kit's parsing of a logical path into a place. No files
//! are touched.
//!
//! - folding twice is folding once;
//! - a protected name stays protected in upper and lower case, and in any
//!   mix of plain-letter case;
//! - a path the kit protects is protected by the engine's names too, and
//!   the check agrees with the names of its steps;
//! - a parsed place has only plain steps, and parses again to itself
//!   (unless its last step is white space alone).

#![no_main]

use agents::files::guard::{fold, named, path_named, vcs_named};
use harness_core::AppId;
use harness_toolkit::files::{resolve, Linked, Place};
use libfuzzer_sys::fuzz_target;

fn place(path: &str) -> Place {
    Place {
        app: AppId::from("app"),
        folder: "f".into(),
        label: "F".into(),
        read_only: false,
        path: path.to_owned(),
    }
}

/// `text` with the case of its plain letters flipped where `mask` says.
fn flipped(text: &str, mask: &[u8]) -> String {
    text.chars()
        .enumerate()
        .map(|(i, c)| {
            let bit = mask.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 == 1);
            match (bit, c.is_ascii_lowercase()) {
                (false, _) => c,
                (true, true) => c.to_ascii_uppercase(),
                (true, false) => c.to_ascii_lowercase(),
            }
        })
        .collect()
}

fn names(text: &str, mask: &[u8]) {
    let folded = fold(text);
    assert_eq!(fold(&folded), folded, "{text:?}");
    if named(text) {
        for other in [text.to_uppercase(), text.to_lowercase(), folded] {
            assert!(named(&other), "{text:?} protected, {other:?} not");
        }
    }
    let path_is = path_named(text);
    assert_eq!(path_is, path_named(&flipped(text, mask)), "{text:?}");
    let steps: Vec<&str> = text.split('/').filter(|s| !s.is_empty()).collect();
    let by_steps = steps
        .iter()
        .enumerate()
        .any(|(i, step)| vcs_named(step) || (i + 1 == steps.len() && named(step)));
    assert_eq!(path_is, by_steps, "{text:?}");
    if place(text).protected() {
        assert!(path_is, "{text:?}");
    }
}

fn parsing(text: &str) {
    let linked = [
        Linked {
            id: "f".into(),
            label: "F".into(),
            read_only: false,
        },
        Linked {
            id: "g".into(),
            label: "Notes".into(),
            read_only: true,
        },
    ];
    let app = AppId::from("app");
    let Ok(at) = resolve(&app, &linked, text) else {
        return;
    };
    if !at.path.is_empty() {
        for step in at.path.split('/') {
            assert!(!matches!(step, "" | "." | ".."), "{text:?}: {:?}", at.path);
            assert!(!step.contains('\\'), "{text:?}: {:?}", at.path);
        }
    }
    assert!(!at.path.chars().any(char::is_control), "{text:?}");
    // A last step of white space alone is trimmed off when parsed again.
    let logical = at.logical();
    if logical.trim_end() != logical {
        return;
    }
    let again = resolve(&app, &linked, &logical).expect("a place parses again");
    assert_eq!((again.folder, again.path), (at.folder, at.path), "{text:?}");
}

fuzz_target!(|data: &[u8]| {
    let (mask, text) = data.split_at(data.len().min(8));
    let text = String::from_utf8_lossy(text);
    names(&text, mask);
    parsing(&text);
});
