// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Storage and the Markdown shadow: saves, revisions, and edits made to
//! either file from outside the engine.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use capsule_core::ManualClock;
use knowledge::{Block, ChangeKind, Document, Error, Inline, KnowledgeBase};

fn doc(title: &str, text: &str) -> Document {
    Document::new(
        title,
        vec![Block::Paragraph {
            content: vec![Inline::plain(text)],
        }],
    )
}

fn open(dir: &Path) -> (KnowledgeBase, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::at(1_000));
    let (kb, _) = KnowledgeBase::open(dir, clock.clone()).unwrap();
    (kb, clock)
}

fn editor(dir: &Path, id: &str) -> PathBuf {
    dir.join("docs").join(format!("{id}.editor.json"))
}

fn shadow(dir: &Path, id: &str) -> PathBuf {
    dir.join("docs").join(format!("{id}.md"))
}

#[test]
fn a_saved_document_has_both_files_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, clock) = open(dir.path());
    let saved = kb.put(None, None, doc("Plans", "Ship the beta.")).unwrap();
    assert!(knowledge::valid_id(&saved.id));
    assert_eq!((saved.revision, saved.updated_at), (1, 1_000));
    let md = std::fs::read_to_string(shadow(dir.path(), &saved.id)).unwrap();
    assert_eq!(md, "---\ntitle: Plans\n---\n\nShip the beta.\n");
    assert!(editor(dir.path(), &saved.id).exists());

    clock.advance(60);
    let next = kb
        .put(
            Some(&saved.id),
            Some(1),
            doc("Plans", "Ship the beta on Friday."),
        )
        .unwrap();
    assert_eq!((next.revision, next.updated_at), (2, 1_060));
    // The same document again changes nothing.
    let same = kb
        .put(
            Some(&saved.id),
            Some(2),
            doc("Plans", "Ship the beta on Friday."),
        )
        .unwrap();
    assert_eq!(same.revision, 2);
    drop(kb);

    let (kb, _) = open(dir.path());
    let entry = kb.get(&saved.id).unwrap();
    assert_eq!(entry.summary.revision, 2);
    assert_eq!(entry.document, doc("Plans", "Ship the beta on Friday."));
    assert_eq!(kb.list().unwrap(), vec![entry.summary]);
}

#[test]
fn a_stale_revision_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("A", "one")).unwrap().id;
    kb.put(Some(&id), Some(1), doc("A", "two")).unwrap();
    assert_eq!(
        kb.put(Some(&id), Some(1), doc("A", "three")),
        Err(Error::Conflict {
            expected: 1,
            current: 2
        })
    );
    assert_eq!(
        kb.delete(&id, Some(1)),
        Err(Error::Conflict {
            expected: 1,
            current: 2
        })
    );
    // Without a base revision the last save wins.
    assert_eq!(
        kb.put(Some(&id), None, doc("A", "three")).unwrap().revision,
        3
    );
}

#[test]
fn unknown_and_unsafe_ids_are_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    for id in ["kb_0000000000000000", "../index", "kb_../../x"] {
        assert_eq!(kb.get(id), Err(Error::NotFound));
        assert_eq!(kb.put(Some(id), None, doc("A", "b")), Err(Error::NotFound));
        assert_eq!(kb.delete(id, None), Err(Error::NotFound));
    }
    assert!(matches!(
        kb.put(None, None, doc(" ", "no title")),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn an_edited_shadow_becomes_the_next_revision() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let mut changes = kb.subscribe();
    let id = kb.put(None, None, doc("Recipe", "Flour.")).unwrap().id;
    assert_eq!(changes.try_recv().unwrap().revision, 1);

    std::fs::write(
        shadow(dir.path(), &id),
        "---\ntitle: Recipe\n---\n\nFlour and *water*.\n",
    )
    .unwrap();
    let report = kb.sync().unwrap();
    assert_eq!(report.from_shadow, vec![id.clone()]);
    let entry = kb.get(&id).unwrap();
    assert_eq!(entry.summary.revision, 2);
    assert_eq!(
        entry.document.blocks,
        vec![Block::Paragraph {
            content: vec![
                Inline::plain("Flour and "),
                Inline::marked("water", &[knowledge::Mark::Italic]),
                Inline::plain(".")
            ]
        }]
    );
    let change = changes.try_recv().unwrap();
    assert_eq!((change.revision, change.kind), (2, ChangeKind::Saved));
    // The editor file has it too.
    let stored = std::fs::read(editor(dir.path(), &id)).unwrap();
    assert_eq!(Document::from_json(&stored).unwrap(), entry.document);

    // A save based on the revision before the shadow edit is refused.
    assert!(matches!(
        kb.put(Some(&id), Some(1), doc("Recipe", "x")),
        Err(Error::Conflict { current: 2, .. })
    ));
}

#[test]
fn a_shadow_edit_without_front_matter_keeps_the_title() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("Kept title", "old")).unwrap().id;
    std::fs::write(shadow(dir.path(), &id), "new words\n").unwrap();
    let entry = kb.get(&id).unwrap();
    assert_eq!(entry.document, doc("Kept title", "new words"));
    // The shadow is written back in its canonical form.
    assert_eq!(
        std::fs::read_to_string(shadow(dir.path(), &id)).unwrap(),
        entry.markdown
    );
}

#[test]
fn a_respelt_shadow_with_the_same_content_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("T", "same words")).unwrap().id;
    let respelt = "---\ntitle: T\n---\nsame\nwords\n";
    std::fs::write(shadow(dir.path(), &id), respelt).unwrap();
    let report = kb.sync().unwrap();
    assert!(report.from_shadow.is_empty(), "{report:?}");
    assert_eq!(kb.get(&id).unwrap().summary.revision, 1);
    assert_eq!(
        std::fs::read_to_string(shadow(dir.path(), &id)).unwrap(),
        respelt
    );
}

#[test]
fn an_edited_editor_file_rewrites_the_shadow() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("T", "before")).unwrap().id;
    std::fs::write(editor(dir.path(), &id), doc("T", "after, longer").to_json()).unwrap();
    let report = kb.sync().unwrap();
    assert_eq!(report.from_editor, vec![id.clone()]);
    assert!(report.conflicts.is_empty());
    assert_eq!(
        std::fs::read_to_string(shadow(dir.path(), &id)).unwrap(),
        "---\ntitle: T\n---\n\nafter, longer\n"
    );
    assert_eq!(kb.get(&id).unwrap().summary.revision, 2);
}

#[test]
fn when_both_files_changed_the_editor_wins_and_the_shadow_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("T", "base")).unwrap().id;
    std::fs::write(editor(dir.path(), &id), doc("T", "editor side").to_json()).unwrap();
    std::fs::write(
        shadow(dir.path(), &id),
        "---\ntitle: T\n---\n\nshadow side\n",
    )
    .unwrap();
    let report = kb.sync().unwrap();
    assert_eq!(report.conflicts, vec![id.clone()]);
    assert_eq!(kb.get(&id).unwrap().document, doc("T", "editor side"));
    let kept = dir.path().join("docs").join(format!("{id}.conflict.md"));
    assert!(std::fs::read_to_string(kept)
        .unwrap()
        .contains("shadow side"));
    // The conflict copy is not taken for a new document.
    assert_eq!(kb.list().unwrap().len(), 1);
}

#[test]
fn a_crash_between_the_two_writes_is_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let (kb, _) = open(dir.path());
        kb.put(None, None, doc("T", "first")).unwrap().id
    };
    // As if the engine stopped after writing the editor file only.
    std::fs::write(editor(dir.path(), &id), doc("T", "second").to_json()).unwrap();
    let clock = Arc::new(ManualClock::at(2_000));
    let (kb, report) = KnowledgeBase::open(dir.path(), clock).unwrap();
    assert_eq!(report.from_editor, vec![id.clone()]);
    assert!(report.conflicts.is_empty());
    let entry = kb.get(&id).unwrap();
    assert_eq!(entry.document, doc("T", "second"));
    assert_eq!(
        std::fs::read_to_string(shadow(dir.path(), &id)).unwrap(),
        entry.markdown
    );
    assert_eq!(kb.search("second", None).unwrap().len(), 1);
}

#[test]
fn a_missing_shadow_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("T", "words")).unwrap().id;
    std::fs::remove_file(shadow(dir.path(), &id)).unwrap();
    assert_eq!(kb.sync().unwrap().restored, vec![id.clone()]);
    assert!(shadow(dir.path(), &id).exists());
    assert_eq!(kb.get(&id).unwrap().summary.revision, 1);
}

#[test]
fn deleting_removes_both_files_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("T", "words")).unwrap().id;
    let mut changes = kb.subscribe();
    kb.delete(&id, Some(1)).unwrap();
    assert!(!editor(dir.path(), &id).exists() && !shadow(dir.path(), &id).exists());
    let change = changes.try_recv().unwrap();
    assert_eq!((change.kind, change.revision), (ChangeKind::Deleted, 1));
    assert_eq!(kb.get(&id), Err(Error::NotFound));
    assert!(kb.search("words", None).unwrap().is_empty());

    // Deleting the editor file from outside deletes the document.
    let other = kb.put(None, None, doc("U", "more")).unwrap().id;
    std::fs::remove_file(editor(dir.path(), &other)).unwrap();
    assert_eq!(kb.sync().unwrap().removed, vec![other.clone()]);
    assert!(!shadow(dir.path(), &other).exists());
    assert!(kb.list().unwrap().is_empty());
}

#[test]
fn a_markdown_file_put_in_the_folder_becomes_a_document() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let docs = dir.path().join("docs");
    std::fs::write(
        docs.join("team notes.md"),
        "# Team notes\n\nWe meet on Tuesdays.\n",
    )
    .unwrap();
    std::fs::write(docs.join("plain.md"), "No heading here.\n").unwrap();
    let report = kb.sync().unwrap();
    assert_eq!(report.imported.len(), 2);
    assert!(!docs.join("team notes.md").exists());
    let titles: Vec<String> = kb.list().unwrap().into_iter().map(|s| s.title).collect();
    assert!(titles.contains(&"Team notes".to_owned()), "{titles:?}");
    assert!(titles.contains(&"plain".to_owned()), "{titles:?}");
    let hits = kb.search("tuesday", None).unwrap();
    assert_eq!(hits.len(), 1);
    let entry = kb.get(&hits[0].id).unwrap();
    assert_eq!(entry.document, doc("Team notes", "We meet on Tuesdays."));
}

#[test]
fn a_damaged_editor_file_is_reported_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("T", "words")).unwrap().id;
    std::fs::write(editor(dir.path(), &id), b"{ not json").unwrap();
    assert_eq!(kb.sync().unwrap().damaged, vec![id.clone()]);
    assert_eq!(
        std::fs::read(editor(dir.path(), &id)).unwrap(),
        b"{ not json"
    );
    // Its last good words stay searchable.
    assert_eq!(kb.search("words", None).unwrap().len(), 1);
}

#[test]
fn markdown_can_be_saved_directly() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let saved = kb
        .put_markdown(
            None,
            None,
            "---\ntitle: From an agent\n---\n\n- one\n- two\n",
        )
        .unwrap();
    assert_eq!(saved.title, "From an agent");
    let entry = kb.get(&saved.id).unwrap();
    assert!(matches!(
        entry.document.blocks[0],
        Block::List { ordered: false, .. }
    ));
    let next = kb
        .put_markdown(Some(&saved.id), Some(1), "- one\n- two\n- three\n")
        .unwrap();
    assert_eq!((next.revision, next.title.as_str()), (2, "From an agent"));
}

#[test]
fn a_shadow_the_format_cannot_hold_is_kept_aside() {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = open(dir.path());
    let id = kb.put(None, None, doc("T", "words")).unwrap().id;
    let deep = format!("{}deep\n", "> ".repeat(40));
    std::fs::write(shadow(dir.path(), &id), &deep).unwrap();
    let report = kb.sync().unwrap();
    assert_eq!(report.conflicts, vec![id.clone()]);
    let kept = dir.path().join("docs").join(format!("{id}.conflict.md"));
    assert_eq!(std::fs::read_to_string(kept).unwrap(), deep);
    let entry = kb.get(&id).unwrap();
    assert_eq!(
        (entry.summary.revision, entry.document),
        (1, doc("T", "words"))
    );
    // Searching and listing still work, and a dropped-in file like it
    // is reported, not imported.
    std::fs::write(dir.path().join("docs").join("deep.md"), &deep).unwrap();
    assert_eq!(kb.sync().unwrap().damaged, vec!["deep".to_owned()]);
    assert_eq!(kb.list().unwrap().len(), 1);
    assert_eq!(kb.search("words", None).unwrap().len(), 1);
}
