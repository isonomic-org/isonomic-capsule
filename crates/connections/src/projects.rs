// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The connections each project of an app has attached, and the project
//! each agent session belongs to.
//!
//! A project is an app's own: the engine knows it only as a name the app
//! gives (Chat keeps its projects in its own database). A project attaches
//! some of the person's connections. A session that joins a project sees
//! only those, while they are ready; a session in no project sees every
//! ready connection, as before projects. A fork stays in its source's
//! project, and a purge of an app's sessions drops their memberships.
//!
//! Kept in `projects.json` in the Capsule directory, written whole and
//! renamed into place before any change is published (persist, then
//! publish). It holds ids only, never a secret. A removed connection's id
//! is ignored when read and dropped at the next write; ids are never
//! reused.

use crate::store::write_whole;
use crate::Connections;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// The longest project name the engine keeps.
pub const MAX_PROJECT_BYTES: usize = 256;

/// One project's attached connections.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectConnections {
    /// The app the project belongs to.
    pub app: String,
    /// The app's own name for the project.
    pub project: String,
    /// The attached connections' ids, in the order attached.
    pub connections: Vec<String>,
}

/// What a session may reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// In no project: every ready connection.
    All,
    /// In a project: only these connections.
    Only(Vec<String>),
}

impl Scope {
    /// Whether the connection `id` is in reach.
    pub fn admits(&self, id: &str) -> bool {
        match self {
            Scope::All => true,
            Scope::Only(ids) => ids.iter().any(|i| i == id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Member {
    session: String,
    app: String,
    project: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    projects: Vec<ProjectConnections>,
    sessions: Vec<Member>,
}

/// The projects' connections and the sessions' projects.
pub struct Projects {
    path: PathBuf,
    connections: Arc<Connections>,
    file: Mutex<File>,
    events: broadcast::Sender<ProjectConnections>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn checked(app: &str, project: &str) -> Result<(), String> {
    if app.trim().is_empty() {
        return Err("A project belongs to an app.".into());
    }
    if project.trim().is_empty() {
        return Err("A project needs a name.".into());
    }
    if project.len() > MAX_PROJECT_BYTES {
        return Err("The project's name is too long.".into());
    }
    Ok(())
}

impl Projects {
    /// Load `projects.json` from `dir`, over the person's `connections`.
    pub fn open(dir: &Path, connections: Arc<Connections>) -> Result<Arc<Self>, String> {
        let path = dir.join("projects.json");
        let file = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<File>(&bytes)
                .map_err(|e| format!("the projects file could not be read: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => File::default(),
            Err(e) => return Err(format!("the projects file could not be read: {e}")),
        };
        Ok(Arc::new(Self {
            path,
            connections,
            file: Mutex::new(file),
            events: broadcast::channel(64).0,
        }))
    }

    /// The person's connections these projects attach.
    pub fn connections(&self) -> &Arc<Connections> {
        &self.connections
    }

    /// Each change to a project's connections, once it is kept.
    pub fn subscribe(&self) -> broadcast::Receiver<ProjectConnections> {
        self.events.subscribe()
    }

    /// The connections `project` of `app` has attached and the engine
    /// still keeps.
    pub fn attached(&self, app: &str, project: &str) -> Vec<String> {
        let file = lock(&self.file);
        self.kept(find(&file, app, project))
    }

    fn kept(&self, project: Option<&ProjectConnections>) -> Vec<String> {
        let Some(p) = project else {
            return Vec::new();
        };
        p.connections
            .iter()
            .filter(|id| self.connections.get(id).is_some())
            .cloned()
            .collect()
    }

    /// Attach the connection `id` to `project` of `app`. Attaching one
    /// already attached changes nothing.
    pub fn attach(&self, app: &str, project: &str, id: &str) -> Result<ProjectConnections, String> {
        checked(app, project)?;
        if self.connections.get(id).is_none() {
            return Err(format!("There is no connection {id}."));
        }
        self.change(app, project, |ids| {
            if !ids.iter().any(|i| i == id) {
                ids.push(id.to_string());
            }
        })
    }

    /// Detach the connection `id` from `project` of `app`. Sessions in
    /// the project lose it from their next call.
    pub fn detach(&self, app: &str, project: &str, id: &str) -> Result<ProjectConnections, String> {
        checked(app, project)?;
        self.change(app, project, |ids| ids.retain(|i| i != id))
    }

    /// Change one project's list: kept first, then published.
    fn change(
        &self,
        app: &str,
        project: &str,
        edit: impl FnOnce(&mut Vec<String>),
    ) -> Result<ProjectConnections, String> {
        let view = {
            let mut file = lock(&self.file);
            let mut next = file.clone();
            let at = match next
                .projects
                .iter()
                .position(|p| p.app == app && p.project == project)
            {
                Some(at) => at,
                None => {
                    next.projects.push(ProjectConnections {
                        app: app.into(),
                        project: project.into(),
                        connections: Vec::new(),
                    });
                    next.projects.len() - 1
                }
            };
            let mut ids = self.kept(Some(&next.projects[at]));
            edit(&mut ids);
            next.projects[at].connections = ids;
            let view = next.projects[at].clone();
            if view.connections.is_empty() {
                next.projects.remove(at);
            }
            self.save(&next)?;
            *file = next;
            view
        };
        let _ = self.events.send(view.clone());
        Ok(view)
    }

    /// Forget `project` of `app`: its connections and its sessions'
    /// membership, which then see what a session in no project sees.
    pub fn forget(&self, app: &str, project: &str) -> Result<(), String> {
        {
            let mut file = lock(&self.file);
            let mut next = file.clone();
            next.projects
                .retain(|p| !(p.app == app && p.project == project));
            next.sessions
                .retain(|m| !(m.app == app && m.project == project));
            self.save(&next)?;
            *file = next;
        }
        let _ = self.events.send(ProjectConnections {
            app: app.into(),
            project: project.into(),
            connections: Vec::new(),
        });
        Ok(())
    }

    /// Put `session` of `app` in `project`, or in none.
    pub fn join(&self, app: &str, session: &str, project: Option<&str>) -> Result<(), String> {
        if let Some(project) = project {
            checked(app, project)?;
        }
        self.members(|sessions| {
            sessions.retain(|m| m.session != session);
            if let Some(project) = project {
                sessions.push(Member {
                    session: session.into(),
                    app: app.into(),
                    project: project.into(),
                });
            }
        })
    }

    /// The project `session` is in, with its app.
    pub fn project_of(&self, session: &str) -> Option<(String, String)> {
        lock(&self.file)
            .sessions
            .iter()
            .find(|m| m.session == session)
            .map(|m| (m.app.clone(), m.project.clone()))
    }

    /// A fork of `from` is in the project `from` is in.
    pub fn forked(&self, from: &str, to: &str) -> Result<(), String> {
        let Some((app, project)) = self.project_of(from) else {
            return Ok(());
        };
        self.join(&app, to, Some(&project))
    }

    /// Every session of `app` was purged: none is in a project now.
    pub fn purged(&self, app: &str) -> Result<(), String> {
        self.members(|sessions| sessions.retain(|m| m.app != app))
    }

    fn members(&self, edit: impl FnOnce(&mut Vec<Member>)) -> Result<(), String> {
        let mut file = lock(&self.file);
        let mut next = file.clone();
        edit(&mut next.sessions);
        if next.sessions == file.sessions {
            return Ok(());
        }
        self.save(&next)?;
        *file = next;
        Ok(())
    }

    /// What `session`, owned by `app`, may reach. A session another app's
    /// project names reaches nothing.
    pub fn scope(&self, app: &str, session: &str) -> Scope {
        let file = lock(&self.file);
        let Some(m) = file.sessions.iter().find(|m| m.session == session) else {
            return Scope::All;
        };
        if m.app != app {
            return Scope::Only(Vec::new());
        }
        Scope::Only(self.kept(find(&file, &m.app, &m.project)))
    }

    fn save(&self, file: &File) -> Result<(), String> {
        let file = File {
            version: 1,
            ..file.clone()
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        write_whole(&self.path, &bytes)
    }
}

fn find<'a>(file: &'a File, app: &str, project: &str) -> Option<&'a ProjectConnections> {
    file.projects
        .iter()
        .find(|p| p.app == app && p.project == project)
}

#[cfg(test)]
#[path = "projects_tests.rs"]
mod tests;
