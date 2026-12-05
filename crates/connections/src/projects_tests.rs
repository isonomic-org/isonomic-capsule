// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;
use crate::{MemoryVault, NewConnection, Options, Server};

const CHAT: &str = "com.isonomic.chat";

/// Connections that never start: a command that does not exist, so
/// nothing is spawned or reached.
fn list(dir: &Path) -> Arc<Connections> {
    Connections::open(dir, Arc::new(MemoryVault::default()), Options::default()).unwrap()
}

fn add(list: &Arc<Connections>, name: &str) -> String {
    list.add(NewConnection {
        name: name.into(),
        key: None,
        server: Server::Local {
            command: "/nonexistent/tool-server".into(),
            args: vec![],
        },
        token: None,
    })
    .unwrap()
    .id
}

#[tokio::test]
async fn a_session_in_a_project_reaches_only_what_it_attached() {
    let dir = tempfile::tempdir().unwrap();
    let list = list(dir.path());
    let (notes, mail) = (add(&list, "Notes"), add(&list, "Mail"));
    let projects = Projects::open(dir.path(), Arc::clone(&list)).unwrap();

    projects.attach(CHAT, "trip", &notes).unwrap();
    projects.join(CHAT, "s-1", Some("trip")).unwrap();
    assert_eq!(
        projects.scope(CHAT, "s-1"),
        Scope::Only(vec![notes.clone()])
    );
    assert!(projects.scope(CHAT, "s-1").admits(&notes));
    assert!(!projects.scope(CHAT, "s-1").admits(&mail));

    // A session in no project sees everything, as before projects.
    assert_eq!(projects.scope(CHAT, "s-2"), Scope::All);
    // Another app's session named here reaches nothing.
    assert_eq!(
        projects.scope("com.isonomic.notes", "s-1"),
        Scope::Only(vec![])
    );
    // Leaving the project.
    projects.join(CHAT, "s-1", None).unwrap();
    assert_eq!(projects.scope(CHAT, "s-1"), Scope::All);
}

#[tokio::test]
async fn attachments_are_kept_before_they_are_published_and_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let list = list(dir.path());
    let notes = add(&list, "Notes");
    let projects = Projects::open(dir.path(), Arc::clone(&list)).unwrap();
    let mut changes = projects.subscribe();

    projects.attach(CHAT, "trip", &notes).unwrap();
    projects.attach(CHAT, "trip", &notes).unwrap();
    let change = changes.recv().await.unwrap();
    // Persist, then publish: the file holds it when the event is seen.
    let file = std::fs::read_to_string(dir.path().join("projects.json")).unwrap();
    assert!(file.contains(&notes), "{file}");
    assert_eq!(change.connections, vec![notes.clone()]);
    projects.join(CHAT, "s-1", Some("trip")).unwrap();
    drop(projects);

    let again = Projects::open(dir.path(), Arc::clone(&list)).unwrap();
    assert_eq!(again.attached(CHAT, "trip"), vec![notes.clone()]);
    assert_eq!(again.project_of("s-1"), Some((CHAT.into(), "trip".into())));
}

#[tokio::test]
async fn detach_forget_and_removed_connections() {
    let dir = tempfile::tempdir().unwrap();
    let list = list(dir.path());
    let (notes, mail) = (add(&list, "Notes"), add(&list, "Mail"));
    let projects = Projects::open(dir.path(), Arc::clone(&list)).unwrap();
    projects.attach(CHAT, "trip", &notes).unwrap();
    projects.attach(CHAT, "trip", &mail).unwrap();
    projects.join(CHAT, "s-1", Some("trip")).unwrap();

    let left = projects.detach(CHAT, "trip", &notes).unwrap();
    assert_eq!(left.connections, vec![mail.clone()]);

    // A removed connection is no longer attached anywhere.
    list.remove(&mail).await.unwrap();
    assert!(projects.attached(CHAT, "trip").is_empty());
    assert_eq!(projects.scope(CHAT, "s-1"), Scope::Only(vec![]));

    projects.attach(CHAT, "trip", &notes).unwrap();
    projects.forget(CHAT, "trip").unwrap();
    assert!(projects.attached(CHAT, "trip").is_empty());
    assert_eq!(projects.scope(CHAT, "s-1"), Scope::All);
}

#[tokio::test]
async fn refusals_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let list = list(dir.path());
    let notes = add(&list, "Notes");
    let projects = Projects::open(dir.path(), Arc::clone(&list)).unwrap();
    assert!(projects.attach(CHAT, "trip", "conn-missing").is_err());
    assert!(projects.attach(CHAT, " ", &notes).is_err());
    assert!(projects.attach("", "trip", &notes).is_err());
    let long = "x".repeat(MAX_PROJECT_BYTES + 1);
    assert!(projects.attach(CHAT, &long, &notes).is_err());
    assert!(projects.join(CHAT, "s-1", Some("")).is_err());
    assert!(!dir.path().join("projects.json").exists());
}

#[tokio::test]
async fn a_fork_stays_in_the_project_and_a_purge_leaves_it() {
    let dir = tempfile::tempdir().unwrap();
    let list = list(dir.path());
    let notes = add(&list, "Notes");
    let projects = Projects::open(dir.path(), Arc::clone(&list)).unwrap();
    projects.attach(CHAT, "trip", &notes).unwrap();
    projects.join(CHAT, "s-1", Some("trip")).unwrap();
    projects
        .join("com.isonomic.notes", "s-9", Some("desk"))
        .unwrap();

    projects.forked("s-1", "s-2").unwrap();
    assert_eq!(projects.scope(CHAT, "s-2"), Scope::Only(vec![notes]));
    projects.forked("s-unknown", "s-3").unwrap();
    assert_eq!(projects.scope(CHAT, "s-3"), Scope::All);

    projects.purged(CHAT).unwrap();
    assert_eq!(projects.project_of("s-1"), None);
    assert_eq!(projects.project_of("s-2"), None);
    assert!(projects.project_of("s-9").is_some());
}

#[test]
fn an_unreadable_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("projects.json"), b"{not json").unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let _guard = rt.enter();
    let list = list(dir.path());
    assert!(Projects::open(dir.path(), list).is_err());
}
