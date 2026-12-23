// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where a change's size check does not reach: a place the app may not
//! read, and a link out of the folder. Each is answered as its folder
//! answers, so the size of something the app may not see is never told.
//! Hermetic: temporary folders.

mod files_bench;

use files_bench::{at, Bench, CHAT};
use harness_core::access::Scope;
use harness_core::kits::files_errors as code;
use harness_core::ScopeKind;
use harness_core::{CallId, SessionId};
use harness_toolkit::files::contract::wait;
use harness_toolkit::files::{ChangeId, FileSystem};
use isonomic_proto::permissions::FolderAccess;

/// Design linked for Chat to change, with a file over the limit of 8.
fn design() -> (Bench, String) {
    let b = Bench::new();
    let id = b.link(CHAT, "Design", FolderAccess::ReadWrite);
    b.allow_changes(CHAT, &id, "Design");
    b.put("Design", "big.md", b"0123456789");
    (b, id)
}

#[test]
fn without_a_standing_read_grant_a_big_file_gets_the_folders_answer() {
    let (b, id) = design();
    let fs = b.another().with_pre_image_max(8);
    let big = at(CHAT, &id, "Design", "big.md");
    assert!(!fs.reversible_at(&big), "with the read grant: too large");
    let scope = Scope {
        kind: ScopeKind::Folder,
        id: id.clone(),
        label: "Design".into(),
    };
    b.permissions.revoke_on(CHAT, &scope).unwrap();
    assert!(
        fs.reversible(&id),
        "the folder's answer, which this test compares with"
    );
    assert!(
        fs.reversible_at(&big),
        "no size is looked at for a place the app may not read"
    );
}

/// A link out of the folder is answered as the folder answers: the size
/// of what it points at is never looked at, and the change is refused as
/// leading out. A link inside the folder to a big file is answered as that
/// file is, as the change through it is refused for its size.
#[test]
fn a_link_out_of_the_folder_gets_the_folders_answer_and_one_inside_its_files() {
    let (b, id) = design();
    let fs = b.another().with_pre_image_max(8);
    b.put("Elsewhere", "huge.md", b"0123456789abcdef");
    b.symlink("Design", "out.md", b.folder("Elsewhere").join("huge.md"));
    b.symlink("Design", "inside.md", "big.md");
    let by = |n: u32| ChangeId {
        session: SessionId::from("s1"),
        call: CallId::from(format!("cal_{n:04}").as_str()),
    };

    let out = at(CHAT, &id, "Design", "out.md");
    assert!(fs.reversible(&id));
    assert_eq!(fs.reversible_at(&out), fs.reversible(&id), "the folder's");
    let refused = wait(fs.write(&out, "x", false, None, &by(1))).unwrap_err();
    assert_eq!(refused.code, code::OUTSIDE_FOLDER);

    let inside = at(CHAT, &id, "Design", "inside.md");
    assert!(!fs.reversible_at(&inside), "the big file's answer");
    let refused = wait(fs.write(&inside, "x", false, None, &by(2))).unwrap_err();
    assert_eq!(refused.code, code::TOO_LARGE);
    assert_eq!(
        std::fs::read(b.folder("Design").join("big.md")).unwrap(),
        b"0123456789"
    );
    assert_eq!(
        std::fs::read(b.folder("Elsewhere").join("huge.md")).unwrap(),
        b"0123456789abcdef"
    );
}
