// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How project presets reach the host: at attach, on every change, and
//! again when the base preset they are made from changes.

use std::sync::{Arc, Mutex};

use capsule_core::ManualClock;
use harness_core::future::BoxFuture;
use harness_core::AppId;
use projects::{preset, Author, Presets, ProjectChange, ProjectStore, Projects};

fn chat() -> AppId {
    AppId::from("com.isonomic.chat")
}

fn projects_on(store: ProjectStore) -> Projects {
    Projects::new(store, Arc::new(ManualClock::at(100)))
}

/// Presets as the host keeps them: versions per (app, id), each above the
/// last. `refuse` names a preset whose versions are turned away.
#[derive(Default)]
struct Recorded {
    puts: Mutex<Vec<(AppId, String, u32, String)>>,
    refuse: Option<String>,
}

impl Recorded {
    fn versions(&self, id: &str) -> Vec<u32> {
        let puts = self.puts.lock().unwrap();
        puts.iter()
            .filter(|(_, i, _, _)| i == id)
            .map(|(_, _, v, _)| *v)
            .collect()
    }
}

impl Presets for Recorded {
    fn latest(&self, app: &AppId, id: &str) -> BoxFuture<'_, Option<(u32, String)>> {
        let found = self
            .puts
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|(a, i, v, t)| (a == app && i == id).then(|| (*v, t.clone())));
        Box::pin(async move { found })
    }

    fn put(&self, app: &AppId, toml: String) -> BoxFuture<'_, Result<(), String>> {
        let parsed = harness_preset::parse(&toml).preset.unwrap();
        let (id, version) = (parsed.reference.id.to_string(), parsed.reference.version);
        let result = if self.refuse.as_deref() == Some(id.as_str()) {
            Err(format!("{id} refused"))
        } else if self.latest_version(app, &id).is_some_and(|v| version <= v) {
            Err(format!("{id} version {version} is not past the stored one"))
        } else {
            self.puts
                .lock()
                .unwrap()
                .push((app.clone(), id, version, toml));
            Ok(())
        };
        Box::pin(async move { result })
    }
}

impl Recorded {
    fn latest_version(&self, app: &AppId, id: &str) -> Option<u32> {
        let puts = self.puts.lock().unwrap();
        puts.iter()
            .rev()
            .find_map(|(a, i, v, _)| (a == app && i == id).then_some(*v))
    }
}

#[tokio::test]
async fn every_change_is_stored_then_registered_then_published() {
    let p = projects_on(ProjectStore::in_memory().unwrap());
    let early = p.create(&chat(), "Before", "").await.unwrap();
    let host = Arc::new(Recorded::default());
    assert!(p.attach(host.clone()).await.unwrap().is_empty());
    // Registered at attach, with its revision as the version.
    assert_eq!(host.versions(&early.id), [early.revision]);
    // Attaching again registers nothing new.
    assert!(p.attach(host.clone()).await.unwrap().is_empty());
    assert_eq!(host.versions(&early.id).len(), 1);

    let heard = Arc::new(Mutex::new(Vec::new()));
    let (h, recorded) = (Arc::clone(&heard), Arc::clone(&host));
    p.listen(move |change| {
        // By the time a listener hears of a change, the host has it.
        if let ProjectChange::Changed(project) = change {
            let has = recorded.versions(&project.id).contains(&project.revision);
            h.lock().unwrap().push((project.revision, has));
        }
    });
    p.put_note(&chat(), &early.id, "k", "v", Author::Person)
        .await
        .unwrap();
    assert_eq!(*heard.lock().unwrap(), [(2, true)]);
    assert_eq!(host.versions(&early.id), [1, 2]);
}

/// The built-in chat preset with its persona changed, as a new engine build
/// would bring it.
fn changed_base() -> String {
    preset::builtin_base()
        .unwrap()
        .replacen("You are Isonomic", "You are Isonomic, changed,", 1)
}

#[tokio::test]
async fn a_changed_base_preset_registers_again_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("registry.db");
    let host = Arc::new(Recorded::default());

    let first = projects_on(ProjectStore::open(&db).unwrap());
    let made = first.create(&chat(), "Trip", "").await.unwrap();
    first.attach(host.clone()).await.unwrap();
    assert_eq!(host.versions(&made.id), [1]);
    drop(first);

    // The next start, on a build whose chat preset changed: the project's
    // revision has not moved, but the host gets the new text, one version on.
    let base = changed_base();
    assert_ne!(base, preset::builtin_base().unwrap());
    let next = projects_on(ProjectStore::open(&db).unwrap()).with_base_preset(base);
    assert!(next.attach(host.clone()).await.unwrap().is_empty());
    assert_eq!(host.versions(&made.id), [1, 2]);
    let (_, text) = host.latest(&chat(), &made.id).await.unwrap();
    assert!(text.contains("You are Isonomic, changed,"), "{text}");

    // Unchanged since: nothing more to register.
    next.attach(host.clone()).await.unwrap();
    assert_eq!(host.versions(&made.id), [1, 2]);

    // The project's next change goes past the bumped version, not back to
    // its revision.
    next.put_note(&chat(), &made.id, "k", "v", Author::Person)
        .await
        .unwrap();
    assert_eq!(next.store().project(&chat(), &made.id).unwrap().revision, 2);
    assert_eq!(host.versions(&made.id), [1, 2, 3]);
}

#[tokio::test]
async fn one_project_that_does_not_register_holds_back_no_other() {
    let p = projects_on(ProjectStore::in_memory().unwrap());
    let a = p.create(&chat(), "A", "").await.unwrap();
    let b = p.create(&chat(), "B", "").await.unwrap();
    let host = Arc::new(Recorded {
        refuse: Some(a.id.clone()),
        ..Recorded::default()
    });
    let failed = p.attach(host.clone()).await.unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(
        (failed[0].app.clone(), failed[0].id.as_str()),
        (chat(), a.id.as_str())
    );
    assert!(failed[0].error.to_string().contains("refused"));
    assert!(host.versions(&a.id).is_empty());
    assert_eq!(host.versions(&b.id), [b.revision]);
}
