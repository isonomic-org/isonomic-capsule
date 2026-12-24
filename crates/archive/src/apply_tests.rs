// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A restore cut short before every move, and then run again.

use std::cell::Cell;
use std::path::Path;

use capsule_core::CapsulePaths;

use super::*;
use crate::{fetch, save, ArchiveKey, Folder};

std::thread_local! {
    /// Moves left before one fails; negative for no limit.
    static LEFT: Cell<i32> = const { Cell::new(-1) };
}

pub(super) fn cut_short() -> std::io::Result<()> {
    LEFT.with(|left| match left.get() {
        0 => Err(std::io::Error::other("cut short")),
        n => {
            left.set(n - 1);
            Ok(())
        }
    })
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn a_restore_cut_short_before_any_move_is_finished_by_the_next_run() {
    let dir = tempfile::tempdir().unwrap();
    let old = CapsulePaths::new(dir.path().join("old"));
    let key = ArchiveKey::new(1, [3; 32]);
    let to = Folder::new(dir.path().join("backup"));
    write(old.root(), "services/postgres/PG_VERSION", "18\n");
    write(old.root(), "blobs/one", "the old computer's");
    write(old.root(), "agents/workspaces/s/a.txt", "work");
    let quiet = Quiet::hold(&old).unwrap();
    let saved = save(&quiet, &key, &to, None, "0", 1).unwrap();

    let mut cut = 0;
    loop {
        let new = CapsulePaths::new(dir.path().join(format!("new-{cut}")));
        write(new.root(), "services/postgres/PG_VERSION", "18\n");
        write(new.root(), "services/postgres/here", "the new computer's");
        fetch(&new, &key, &to, &saved.head).unwrap();
        let quiet = Quiet::hold(&new).unwrap();
        LEFT.with(|left| left.set(cut));
        let first = apply(&quiet, "s");
        LEFT.with(|left| left.set(-1));
        if first.is_err() {
            // Neither another fetch nor a save may take what is half there.
            assert!(matches!(
                fetch(&new, &key, &to, &saved.head),
                Err(Error::Unfinished)
            ));
            assert!(matches!(
                save(&quiet, &key, &to, None, "0", 1),
                Err(Error::Unfinished)
            ));
            apply(&quiet, "another").unwrap().unwrap();
        }
        let read = |path: &str| std::fs::read_to_string(new.root().join(path)).ok();
        assert_eq!(read("blobs/one").unwrap(), "the old computer's");
        assert_eq!(read("agents/workspaces/s/a.txt").unwrap(), "work");
        assert_eq!(read("services/postgres/here"), None);
        let aside = "replaced/s/services/postgres/here";
        assert_eq!(read(aside).unwrap(), "the new computer's");
        assert!(new.root().join("replaced/s/registry.db").is_file());
        assert!(!new.root().join("restore").exists());
        assert_eq!(apply(&quiet, "s").unwrap(), None, "nothing is left to do");
        if first.is_ok() {
            break;
        }
        cut += 1;
    }
    assert!(cut >= 6, "every move was cut: {cut}");
}
