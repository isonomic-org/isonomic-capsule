// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The search's bounds and its checks of the folder on the way. Hermetic:
//! a temporary folder; the check is a closure counting its calls.

use std::cell::Cell;

use cap_std::fs::Dir;
use harness_core::AppId;
use harness_toolkit::files::{Hit, Place};

use super::{search, MAX_HITS};

fn folder() -> (tempfile::TempDir, Dir) {
    let dir = tempfile::tempdir().unwrap();
    let handle = Dir::open_ambient_dir(dir.path(), cap_std::ambient_authority()).unwrap();
    (dir, handle)
}

fn root() -> Place {
    Place {
        app: AppId::from("chat"),
        folder: "f1".into(),
        label: "Design".into(),
        read_only: true,
        path: String::new(),
    }
}

fn find(dir: &Dir, query: &str, text: bool) -> Vec<Hit> {
    search(dir, &root(), "", (query, text), &|| true).expect("allowed")
}

/// Many short matching lines give at most the cap, and the first ones in
/// the answer's order: by path, then by line.
#[test]
fn text_hits_stop_at_the_cap_and_are_the_first() {
    let (tmp, dir) = folder();
    let lines = "x\n".repeat(MAX_HITS + MAX_HITS / 2);
    for name in ["b.md", "a.md"] {
        std::fs::write(tmp.path().join(name), &lines).unwrap();
    }
    let hits = find(&dir, "x", true);
    assert_eq!(hits.len(), MAX_HITS);
    for (i, hit) in hits.iter().enumerate() {
        assert_eq!(hit.path, "a.md");
        assert_eq!(hit.line.as_ref().map(|l| l.0), Some(i + 1));
    }
}

/// Past twice the cap of name hits, the best are kept, then by path.
#[test]
fn name_hits_stop_at_the_cap_and_are_the_best() {
    let (tmp, dir) = folder();
    for n in 0..(2 * MAX_HITS + 10) {
        std::fs::write(tmp.path().join(format!("zz{n:06}")), "").unwrap();
    }
    std::fs::write(tmp.path().join("query"), "").unwrap();
    let hits = find(&dir, "query", false);
    assert_eq!(hits.len(), 1, "only the one name matches");
    let hits = find(&dir, "z", false);
    assert_eq!(hits.len(), MAX_HITS);
    let paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort_unstable();
    assert_eq!(paths, sorted);
    assert_eq!(paths[0], "zz000000");
    assert_eq!(paths[MAX_HITS - 1], format!("zz{:06}", MAX_HITS - 1));
}

/// The folder is checked on entering each folder and before the answer:
/// a check that fails at any of them answers nothing.
#[test]
fn a_search_whose_folder_is_no_longer_allowed_answers_nothing() {
    let (tmp, dir) = folder();
    for sub in ["one", "one/two"] {
        std::fs::create_dir_all(tmp.path().join(sub)).unwrap();
        std::fs::write(tmp.path().join(sub).join("notes.md"), "x\n").unwrap();
    }
    let calls = Cell::new(0);
    let all = || {
        calls.set(calls.get() + 1);
        true
    };
    let hits = search(&dir, &root(), "", ("notes", false), &all).unwrap();
    assert_eq!(hits.len(), 2);
    // The root, `one`, `one/two`, then the answer.
    let checks = calls.get();
    assert_eq!(checks, 4);
    for fails_at in 1..=checks {
        let seen = Cell::new(0);
        let still = || {
            seen.set(seen.get() + 1);
            seen.get() < fails_at
        };
        let got = search(&dir, &root(), "", ("x", true), &still);
        assert!(got.is_none(), "a failed check {fails_at} answered");
        assert_eq!(seen.get(), fails_at, "nothing is checked after it");
    }
}
