// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use harness_core::AppId;

use crate::model::{Author, ProjectError, MAX_FILES, MAX_NOTES};
use crate::store::{Changes, ProjectStore};

fn chat() -> AppId {
    AppId::from("com.isonomic.chat")
}

#[test]
fn a_project_keeps_its_files_and_memory_and_counts_revisions() {
    let store = ProjectStore::in_memory().unwrap();
    let p = store
        .create(&chat(), " Trip ", "Plan by train.", 10)
        .unwrap();
    assert_eq!(
        (p.id.as_str(), p.name.as_str(), p.revision),
        ("project-1", "Trip", 1)
    );

    store
        .put_file(&chat(), &p.id, "route.txt", "Lisbon to Porto", 11)
        .unwrap();
    store
        .put_note(&chat(), &p.id, "budget", "500 euros", Author::Person, 12)
        .unwrap();
    store
        .put_note(&chat(), &p.id, "seat", "Window", Author::Model, 13)
        .unwrap();
    let d = store.detail(&chat(), &p.id).unwrap();
    assert_eq!(d.project.revision, 4);
    assert_eq!(d.project.updated_at, 13);
    assert_eq!(d.files[0].text, "Lisbon to Porto");
    // Newest first.
    let keys: Vec<_> = d.memory.iter().map(|n| n.key.as_str()).collect();
    assert_eq!(keys, ["seat", "budget"]);
    assert_eq!(d.memory[0].by, Author::Model);

    // Replacing keeps one note under the key.
    store
        .put_note(&chat(), &p.id, "budget", "600 euros", Author::Model, 14)
        .unwrap();
    assert_eq!(store.memory(&chat(), &p.id).unwrap().len(), 2);
    store.remove_note(&chat(), &p.id, "seat", 15).unwrap();
    assert!(matches!(
        store.remove_note(&chat(), &p.id, "seat", 16),
        Err(ProjectError::NotFound(_))
    ));
    // A refused change moves nothing.
    assert_eq!(store.project(&chat(), &p.id).unwrap().revision, 6);
}

#[test]
fn another_apps_project_is_not_found() {
    let store = ProjectStore::in_memory().unwrap();
    let p = store.create(&chat(), "Mine", "", 1).unwrap();
    let other = AppId::from("com.example.other");
    assert!(matches!(
        store.project(&other, &p.id),
        Err(ProjectError::NotFound(_))
    ));
    assert!(matches!(
        store.put_note(&other, &p.id, "k", "v", Author::Model, 2),
        Err(ProjectError::NotFound(_))
    ));
    assert!(matches!(
        store.delete(&other, &p.id),
        Err(ProjectError::NotFound(_))
    ));
    assert!(store.list(Some(&other), None).unwrap().is_empty());
    assert!(matches!(
        store.project(&chat(), "chat"),
        Err(ProjectError::NotFound(_))
    ));
}

#[test]
fn updates_archive_and_delete() {
    let store = ProjectStore::in_memory().unwrap();
    let a = store.create(&chat(), "A", "", 1).unwrap();
    let b = store.create(&chat(), "B", "", 1).unwrap();
    let changes = Changes {
        archived: Some(true),
        instructions: Some("Be brief.".into()),
        ..Changes::default()
    };
    let a = store.update(&chat(), &a.id, &changes, 2).unwrap();
    assert!(a.archived);
    assert_eq!(
        (a.name.as_str(), a.instructions.as_str()),
        ("A", "Be brief.")
    );
    let live = store.list(Some(&chat()), Some(false)).unwrap();
    assert_eq!(live.iter().map(|p| &p.id).collect::<Vec<_>>(), [&b.id]);

    store
        .put_note(&chat(), &b.id, "k", "v", Author::Person, 3)
        .unwrap();
    store.delete(&chat(), &b.id).unwrap();
    // A deleted project's id is never minted again.
    let c = store.create(&chat(), "C", "", 4).unwrap();
    assert_eq!(c.id, "project-3");
    assert!(store.memory(&chat(), &c.id).unwrap().is_empty());
}

#[test]
fn counts_are_capped() {
    let store = ProjectStore::in_memory().unwrap();
    let p = store.create(&chat(), "Full", "", 1).unwrap();
    for i in 0..MAX_NOTES {
        store
            .put_note(&chat(), &p.id, &format!("k{i}"), "v", Author::Model, 2)
            .unwrap();
    }
    assert!(matches!(
        store.put_note(&chat(), &p.id, "one-more", "v", Author::Model, 3),
        Err(ProjectError::TooLarge(_))
    ));
    // Replacing a note at the cap is fine.
    store
        .put_note(&chat(), &p.id, "k0", "w", Author::Model, 3)
        .unwrap();
    for i in 0..MAX_FILES {
        store
            .put_file(&chat(), &p.id, &format!("f{i}"), "t", 4)
            .unwrap();
    }
    assert!(matches!(
        store.put_file(&chat(), &p.id, "extra", "t", 5),
        Err(ProjectError::TooLarge(_))
    ));
}

#[test]
fn projects_survive_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    {
        let store = ProjectStore::open(&path).unwrap();
        let p = store.create(&chat(), "Kept", "", 1).unwrap();
        store
            .put_note(&chat(), &p.id, "k", "v", Author::Model, 2)
            .unwrap();
    }
    let store = ProjectStore::open(&path).unwrap();
    let d = store.detail(&chat(), "project-1").unwrap();
    assert_eq!((d.project.name.as_str(), d.memory.len()), ("Kept", 1));
}
