// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Chat projects (plan: `docs/plans/projects.md`): an app's conversations
//! grouped under a name, with their own instructions, files and memory.
//!
//! A project reaches the agents host as a preset of its owner app, with the
//! project's id and revision, so `sessions.create { preset: "project-<n>" }`
//! starts a conversation in it and `sessions.list { preset }` lists them.
//! The model reads and updates the memory through the tools in [`tools`].
//!
//! Every change is committed first, then the project's preset is
//! registered, then listeners hear of it.

pub mod model;
pub mod preset;
pub mod store;
#[cfg(test)]
mod store_tests;
pub mod tools;
pub mod wire;

use std::sync::{Arc, Mutex, OnceLock};

use capsule_core::Clock;
use harness_core::future::BoxFuture;
use harness_core::{AppId, PresetId};
use harness_host::{AppKind, Caller, Host};

pub use model::{Author, Detail, FileSummary, MemoryNote, Project, ProjectError, ProjectFile};
pub use store::{Changes, ProjectStore};

/// Where project presets go: the agents host.
pub trait Presets: Send + Sync {
    /// The latest version of the app's preset `id`, if it has one.
    fn version(&self, app: &AppId, id: &str) -> BoxFuture<'_, Option<u32>>;
    /// Store `toml` as a new version of one of the app's presets.
    fn put(&self, app: &AppId, toml: String) -> BoxFuture<'_, Result<(), String>>;
}

fn owner(app: &AppId) -> Caller {
    // Presets are kept per app; the kind plays no part in storing one.
    Caller::app(app.as_str(), AppKind::FirstParty)
}

impl Presets for Host {
    fn version(&self, app: &AppId, id: &str) -> BoxFuture<'_, Option<u32>> {
        let (caller, id) = (owner(app), PresetId::from(id));
        Box::pin(async move {
            let stored = self.get_preset(&caller, &id).await.ok()?;
            (stored.owner.is_some()).then_some(stored.reference.version)
        })
    }

    fn put(&self, app: &AppId, toml: String) -> BoxFuture<'_, Result<(), String>> {
        let caller = owner(app);
        Box::pin(async move {
            self.put_preset(&caller, toml)
                .await
                .map(|_| ())
                .map_err(|e| format!("{e:?}"))
        })
    }
}

/// What changed, for listeners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectChange {
    Changed(Project),
    Deleted { app: AppId, id: String },
}

type Listener = Box<dyn Fn(&ProjectChange) + Send + Sync>;

/// The engine's projects.
pub struct Projects {
    store: ProjectStore,
    clock: Arc<dyn Clock>,
    presets: OnceLock<Arc<dyn Presets>>,
    /// One registration at a time, so versions reach the host in order.
    registering: tokio::sync::Mutex<()>,
    listeners: Mutex<Vec<Listener>>,
}

impl Projects {
    pub fn new(store: ProjectStore, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            clock,
            presets: OnceLock::new(),
            registering: tokio::sync::Mutex::new(()),
            listeners: Mutex::new(Vec::new()),
        }
    }

    pub fn store(&self) -> &ProjectStore {
        &self.store
    }

    fn now(&self) -> i64 {
        self.clock.now_unix()
    }

    /// Hand presets to the host once it runs, and register every project's,
    /// archived or not: their conversations stay open. Call before the
    /// broker serves. A second call keeps the first host.
    pub async fn attach(&self, presets: Arc<dyn Presets>) -> Result<(), ProjectError> {
        let _ = self.presets.set(presets);
        for project in self.store.list(None, None)? {
            self.register(&project.app, &project.id).await?;
        }
        Ok(())
    }

    /// Hear of every change after it is stored and its preset registered.
    pub fn listen(&self, f: impl Fn(&ProjectChange) + Send + Sync + 'static) {
        self.lock_listeners().push(Box::new(f));
    }

    fn lock_listeners(&self) -> std::sync::MutexGuard<'_, Vec<Listener>> {
        self.listeners.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Compose the project's preset from what is stored now and give it to
    /// the host, unless the host already has this revision or a later one.
    async fn register(&self, app: &AppId, id: &str) -> Result<(), ProjectError> {
        let Some(presets) = self.presets.get() else {
            return Ok(());
        };
        let _one = self.registering.lock().await;
        let detail = self.store.detail(app, id)?;
        let stored = presets.version(app, id).await.unwrap_or(0);
        if stored >= detail.project.revision {
            return Ok(());
        }
        let text = preset::compose(&detail).map_err(ProjectError::Store)?;
        presets.put(app, text).await.map_err(ProjectError::Store)
    }

    /// Register, then tell listeners.
    async fn publish(&self, app: &AppId, id: &str) -> Result<Project, ProjectError> {
        self.register(app, id).await?;
        let project = self.store.project(app, id)?;
        let change = ProjectChange::Changed(project.clone());
        for f in self.lock_listeners().iter() {
            f(&change);
        }
        Ok(project)
    }

    pub async fn create(
        &self,
        app: &AppId,
        name: &str,
        instructions: &str,
    ) -> Result<Project, ProjectError> {
        let project = self.store.create(app, name, instructions, self.now())?;
        self.publish(app, &project.id).await
    }

    pub async fn update(
        &self,
        app: &AppId,
        id: &str,
        changes: &Changes,
    ) -> Result<Project, ProjectError> {
        self.store.update(app, id, changes, self.now())?;
        self.publish(app, id).await
    }

    /// Delete the project, its files and memory. Its conversations stay,
    /// on the preset version they were created with.
    pub async fn delete(&self, app: &AppId, id: &str) -> Result<(), ProjectError> {
        self.store.delete(app, id)?;
        let change = ProjectChange::Deleted {
            app: app.clone(),
            id: id.to_string(),
        };
        for f in self.lock_listeners().iter() {
            f(&change);
        }
        Ok(())
    }

    pub async fn put_file(
        &self,
        app: &AppId,
        id: &str,
        name: &str,
        text: &str,
    ) -> Result<FileSummary, ProjectError> {
        let file = self.store.put_file(app, id, name, text, self.now())?;
        self.publish(app, id).await?;
        Ok(file)
    }

    pub async fn remove_file(&self, app: &AppId, id: &str, name: &str) -> Result<(), ProjectError> {
        self.store.remove_file(app, id, name, self.now())?;
        self.publish(app, id).await.map(|_| ())
    }

    pub async fn put_note(
        &self,
        app: &AppId,
        id: &str,
        key: &str,
        text: &str,
        by: Author,
    ) -> Result<MemoryNote, ProjectError> {
        let note = self.store.put_note(app, id, key, text, by, self.now())?;
        self.publish(app, id).await?;
        Ok(note)
    }

    pub async fn remove_note(&self, app: &AppId, id: &str, key: &str) -> Result<(), ProjectError> {
        self.store.remove_note(app, id, key, self.now())?;
        self.publish(app, id).await.map(|_| ())
    }

    /// Whether the app has a project, so the project tools are worth
    /// offering to its new sessions.
    pub fn has_projects(&self, app: &AppId) -> bool {
        self.store
            .list(Some(app), None)
            .is_ok_and(|list| !list.is_empty())
    }
}
