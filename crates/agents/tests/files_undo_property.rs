// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Invariant 7 over generated changes: whatever writes, appends, moves
//! and moves to the Trash a session makes in a folder, undoing every one
//! that was made, latest first, leaves the folder byte for byte as it
//! began and the Trash as empty as it was. Hermetic: temporary folders,
//! the in-memory key store, a fixed seed.

mod files_bench;

use files_bench::{at, Bench, CHAT};
use harness_core::{AppId, CallId, SessionId};
use harness_toolkit::files::contract::wait;
use harness_toolkit::files::{ChangeId, FileSystem};
use isonomic_proto::permissions::FolderAccess;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Op {
    Write(&'static str, Vec<u8>, bool),
    Move(&'static str, &'static str),
    Trash(&'static str),
}

fn place() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["a.md", "b.md", "d", "d/c.md", "d/e/f.md", "g"])
}

fn text() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(prop::sample::select(b"ab\n\r\t z".to_vec()), 0..12)
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (place(), text(), any::<bool>()).prop_map(|(p, t, a)| Op::Write(p, t, a)),
        (place(), place()).prop_map(|(a, b)| Op::Move(a, b)),
        place().prop_map(Op::Trash),
    ]
}

fn seed() -> impl Strategy<Value = Vec<(&'static str, Vec<u8>)>> {
    prop::collection::vec((place(), text()), 0..5)
}

fn call(n: usize) -> ChangeId {
    ChangeId {
        session: SessionId::from("s1"),
        call: CallId::from(format!("cal_{n:04}").as_str()),
    }
}

fn trash(b: &Bench) -> usize {
    ["files", "info"]
        .iter()
        .filter_map(|sub| std::fs::read_dir(b.trash().join(sub)).ok())
        .map(Iterator::count)
        .sum()
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: None,
        // The same cases on every run: a failure shows again on a rerun.
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x0707_2026),
        ..ProptestConfig::default()
    })]

    #[test]
    fn changes_then_their_undos_leave_the_folder_as_it_began(
        files in seed(),
        ops in prop::collection::vec(op(), 1..10),
    ) {
        let b = Bench::new();
        let id = b.link(CHAT, "Design", FolderAccess::ReadWrite);
        b.allow_changes(CHAT, &id, "Design");
        let root = b.folder("Design");
        for (path, bytes) in &files {
            // A file under a file cannot be made; it is left out.
            let at = root.join(path);
            if std::fs::create_dir_all(at.parent().unwrap()).is_ok() && !at.is_dir() {
                std::fs::write(at, bytes).unwrap();
            }
        }
        let before = b.snapshot("Design");
        let in_trash = trash(&b);
        let fs = &b.files;
        let mut made = Vec::new();
        for (n, op) in ops.iter().enumerate() {
            let by = call(n);
            let done = match op {
                Op::Write(p, t, append) => {
                    let text = String::from_utf8(t.clone()).unwrap();
                    wait(fs.write(&at(CHAT, &id, "Design", p), &text, *append, None, &by))
                }
                Op::Move(from, to) => wait(fs.rename(
                    &at(CHAT, &id, "Design", from),
                    &at(CHAT, &id, "Design", to),
                    &by,
                )),
                Op::Trash(p) => wait(fs.trash(&at(CHAT, &id, "Design", p), &by)),
            };
            if done.is_ok() {
                made.push(by);
            }
        }
        for by in made.iter().rev() {
            let undone = wait(fs.undo(&AppId::from(CHAT), by));
            prop_assert!(undone.is_ok(), "{by:?}: {undone:?}");
        }
        prop_assert_eq!(b.snapshot("Design"), before);
        prop_assert_eq!(trash(&b), in_trash);
    }
}
