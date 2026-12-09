// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Invariant 4 of the tool kits design, as a property test against the
//! real grants: a session approval for one scope never covers another
//! scope, a fork, or a session after purge.
//!
//! Any sequence of "allow for this chat", fork and purge is run against
//! the engine's permissions and against a plain model of what should hold;
//! after every step each session's answer for each folder must be the
//! model's. A fork is a new session: it starts with nothing.

mod support;

use std::collections::BTreeSet;

use isonomic_proto::agents::kits::{GrantAnswer, Remember};
use isonomic_proto::agents::AppId;
use isonomic_proto::permissions::FolderAccess;
use proptest::prelude::*;
use support::*;

const FOLDERS: usize = 3;
const SESSIONS: usize = 3;

#[derive(Clone, Debug)]
enum Step {
    /// "Allow for this chat": a session, a folder.
    Allow(usize, usize),
    /// Fork a session: a new one takes the next free number.
    Fork(usize),
    /// Purge a session.
    Purge(usize),
}

fn step() -> impl Strategy<Value = Step> {
    // Session numbers reach past the first ones, so forks are used too.
    let any_session = 0..SESSIONS * 3;
    prop_oneof![
        3 => (any_session.clone(), 0..FOLDERS).prop_map(|(s, f)| Step::Allow(s, f)),
        1 => any_session.clone().prop_map(Step::Fork),
        1 => any_session.prop_map(Step::Purge),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn a_session_approval_covers_its_own_session_and_scope_only(
        steps in proptest::collection::vec(step(), 1..24)
    ) {
        let world = World::new();
        let p = world.service().permissions();
        let mut folders = Vec::new();
        for n in 0..FOLDERS {
            let path = world.folder(&format!("Folder{n}"));
            let held = link(&p, CHAT, &path, FolderAccess::ReadWrite).unwrap();
            folders.push(held.folders[n].id.clone());
        }
        // Notes holds the first folder too: its sessions share no answer.
        link(&p, NOTES, &world.folder("Folder0"), FolderAccess::ReadWrite).unwrap();
        let notes_folder = list(&p, NOTES).folders[0].id.clone();

        let chat = AppId::from(CHAT);
        let mut sessions = SESSIONS;
        let mut allowed: BTreeSet<(usize, usize)> = BTreeSet::new();
        let name = |s: usize| format!("s{s}");
        for step in steps {
            match step {
                Step::Allow(s, f) if s < sessions => {
                    let scope = folder_scope(&folders[f]);
                    p.remember(&chat, &session(&name(s)), &WRITE, &scope, &Remember::Session);
                    allowed.insert((s, f));
                }
                Step::Fork(s) if s < sessions => sessions += 1,
                Step::Purge(s) if s < sessions => {
                    p.forget(&[session(&name(s))]);
                    allowed.retain(|(held, _)| *held != s);
                }
                _ => {}
            }
            for s in 0..sessions {
                for (f, id) in folders.iter().enumerate() {
                    let want = match allowed.contains(&(s, f)) {
                        true => GrantAnswer::Allow,
                        false => GrantAnswer::Ask,
                    };
                    prop_assert_eq!(check(&p, CHAT, &name(s), &WRITE, id), want, "session {} folder {}", s, f);
                }
                // The same session id under another app's name is another
                // session; a folder nobody linked is denied, not asked.
                prop_assert_eq!(check(&p, NOTES, &name(s), &WRITE, &notes_folder), GrantAnswer::Ask);
                prop_assert!(denied(check(&p, CHAT, &name(s), &WRITE, "folder-999")));
            }
        }
    }
}
