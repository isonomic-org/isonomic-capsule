// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Finishing a restore stopped part-way: the mark, putting back, and the
//! restored ID's log as found.

use super::*;

#[test]
fn a_mark_reads_back_as_written() {
    let mark = Mark {
        aside: "replaced-20270115T080000Z".into(),
        id: "did:isonomic:abc".into(),
        whole: true,
        records: vec!["kit".into(), "logs".into(), "person.log".into()],
    };
    assert_eq!(Mark::from_text(&mark.to_text()), Some(mark));
    assert_eq!(
        Mark::from_text("aside 2f\nid x\nwhole no\n"),
        None,
        "a path"
    );
    assert_eq!(Mark::from_text("aside 61\nid x\nwhole maybe\n"), None);
    assert_eq!(Mark::from_text("id x\n"), None);
}

#[test]
fn no_mark_is_nothing_to_finish() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(finish(dir.path()).unwrap(), Finished::Nothing);
}

#[test]
fn a_mark_naming_no_plain_record_is_refused() {
    for bad in ["", ".", "..", "a/b"] {
        let mark = Mark {
            aside: "replaced-1".into(),
            id: "x".into(),
            whole: false,
            records: vec!["kit".into(), bad.into()],
        };
        assert_eq!(Mark::from_text(&mark.to_text()), None, "{bad:?}");
    }
}

/// Every file under `dir`, with its bytes.
fn files(dir: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(at) = todo.pop() {
        for entry in std::fs::read_dir(&at).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_path_buf();
                out.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// This Capsule's own ID set aside whole, and a restore that wrote its
/// key labels, a log of the directory and a record that does not
/// decode. What the ID was is returned.
fn stopped_after_writing(root: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let dir = root.join("identity");
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(dir.join("person.log"), "the ID").unwrap();
    std::fs::write(dir.join("logs").join("a.log"), "a log").unwrap();
    std::fs::write(dir.join("kit"), "exported_at 1\n").unwrap();
    let before = files(&dir);
    let mut mark = Mark {
        aside: "replaced-1".into(),
        id: "did:iso:restored".into(),
        whole: false,
        records: super::super::aside::records(&dir).unwrap(),
    };
    write(&dir, &mark).unwrap();
    let aside = dir.join("replaced-1");
    std::fs::create_dir(&aside).unwrap();
    for name in &mark.records {
        std::fs::rename(dir.join(name), aside.join(name)).unwrap();
    }
    mark.whole = true;
    write(&dir, &mark).unwrap();
    std::fs::create_dir(dir.join("logs")).unwrap();
    std::fs::write(dir.join("logs").join("b.log"), "the kit's").unwrap();
    std::fs::write(dir.join("keys"), "generation 2\n").unwrap();
    std::fs::write(dir.join("person.log"), "not a log").unwrap();
    before
}

/// Putting back stopped after each of its steps, then run again,
/// ends with the ID byte for byte as it was, and no mark.
#[test]
fn a_put_back_stopped_at_any_step_finishes_the_same_when_run_again() {
    let mut stop = 0;
    let mut reached = Vec::new();
    loop {
        let root = tempfile::tempdir().unwrap();
        let before = stopped_after_writing(root.path());
        let count = std::cell::Cell::new(0);
        let last = std::cell::Cell::new(None);
        let at = |step: Undo| {
            count.set(count.get() + 1);
            match count.get() > stop {
                true => {
                    last.set(Some(step));
                    Err(io::Error::other("stopped"))
                }
                false => Ok(()),
            }
        };
        let first = finish_at(root.path(), &at);
        let dir = root.path().join("identity");
        if first.is_ok() {
            assert_eq!(files(&dir), before, "unstopped");
            break;
        }
        let step = last.get().unwrap();
        reached.push(step);
        let mark = read(&dir).unwrap().expect("the mark stays");
        if step == Undo::Unwhole {
            assert!(!mark.whole, "rewritten as not whole");
            assert!(!dir.join("person.log").exists(), "nothing moved back yet");
        }
        assert_eq!(finish(root.path()).unwrap(), Finished::PutBack);
        assert_eq!(files(&dir), before, "step {stop}");
        assert!(!dir.join("replaced-1").exists(), "step {stop}");
        stop += 1;
    }
    use Undo::*;
    assert_eq!(
        reached,
        [Removed, Removed, Removed, Unwhole, MovedBack, MovedBack, MovedBack],
        "three removals, the mark rewritten, three moves back"
    );
}

/// What stands where the restored log goes.
type Put = fn(&Path);

/// A restored log that is not text, or is not a plain file, is not the
/// kit's ID: the ID is put back, and nothing opens what is in its place.
#[test]
fn a_log_not_text_or_not_a_file_is_put_back() {
    let unreadable: [(&str, Put); 3] = [
        ("not text", |log| {
            std::fs::write(log, [0xff, 0xfe, b'\n']).unwrap()
        }),
        ("a pipe", |log| {
            let path = std::ffi::CString::new(log.as_os_str().as_bytes()).unwrap();
            // SAFETY: `path` is a valid, NUL-terminated C string.
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        }),
        ("a link", |log| {
            let target = log.with_file_name("elsewhere");
            std::fs::write(&target, "not a log").unwrap();
            std::os::unix::fs::symlink(&target, log).unwrap();
        }),
    ];
    for (what, put) in unreadable {
        let root = tempfile::tempdir().unwrap();
        let before = stopped_after_writing(root.path());
        let log = root.path().join("identity").join("person.log");
        std::fs::remove_file(&log).unwrap();
        put(&log);
        assert_eq!(finish(root.path()).unwrap(), Finished::PutBack, "{what}");
        let dir = root.path().join("identity");
        assert_eq!(files(&dir), before, "{what}");
        assert!(!dir.join(MARK).exists(), "{what}");
    }
}

#[test]
fn a_mark_whose_folder_is_gone_is_cleared_and_nothing_else_is_touched() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("identity");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("person.log"), "the ID").unwrap();
    std::fs::write(dir.join("other"), "kept").unwrap();
    let mark = Mark {
        aside: "replaced-1".into(),
        id: "did:iso:restored".into(),
        whole: true,
        records: vec!["person.log".into()],
    };
    write(&dir, &mark).unwrap();
    let before = files(&dir);
    assert_eq!(finish(root.path()).unwrap(), Finished::PutBack);
    let mut after = files(&dir);
    after.push((MARK.into(), mark.to_text().into_bytes()));
    after.sort();
    assert_eq!(after, before, "only the mark is gone");
}

#[test]
fn a_record_both_in_place_and_aside_is_left_with_the_mark() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("identity");
    let aside = dir.join("replaced-1");
    std::fs::create_dir_all(&aside).unwrap();
    for at in [&dir, &aside] {
        std::fs::write(at.join("logs"), "one").unwrap();
    }
    std::fs::write(dir.join("person.log"), "the ID").unwrap();
    let mark = Mark {
        aside: "replaced-1".into(),
        id: "did:iso:restored".into(),
        whole: false,
        records: vec!["logs".into(), "person.log".into()],
    };
    write(&dir, &mark).unwrap();
    let before = files(&dir);
    let refused = finish(root.path()).unwrap_err();
    assert_eq!(refused.aside, Some(aside));
    assert_eq!(files(&dir), before, "nothing changed");
}

#[test]
fn a_mark_that_cannot_be_read_is_left_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let identity = dir.path().join("identity");
    std::fs::create_dir(&identity).unwrap();
    std::fs::write(identity.join(MARK), "not a mark").unwrap();
    assert!(finish(dir.path()).is_err());
    assert!(identity.join(MARK).exists());
}
