// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The four `permissions` calls (`isonomic-sdk/docs/interfaces/
//! permissions.md`). `proto::auth` has already kept apps out of grant and
//! revoke, out of other apps' lists, and away from kits their manifests do
//! not name.
//!
//! A folder is judged and opened (`folder.rs`) before anything is written:
//! a place that can never be linked answers `not_linkable` and leaves no
//! trace.

use std::path::{Path, PathBuf};

use isonomic_proto::agents::kits::{Effect, Remember, Scope, ScopeKind, KITS};
use isonomic_proto::agents::AppId;
use isonomic_proto::auth::authorize_kit;
use isonomic_proto::permissions::{
    FolderAccess, GrantPermission, Grantable, KitState, KitSwitch, LinkFolder, LinkedFolder,
    Permissions as Listed, RememberedApproval, Revocable, FILES_KIT,
};
use isonomic_proto::{Call, ErrorCode, Manifest, Reply, WireError};

use super::folder::{self, Refused};
use super::store::{Folder, Held};
use super::{Open, Permissions, ANY};
use crate::person::IdentityError;
use crate::resources::kind;

/// The kit whose switch stands for two grants.
const WEB_KIT: &str = "web";

fn error(code: ErrorCode, message: impl Into<String>) -> WireError {
    WireError::new(code, message)
}

fn not_found() -> WireError {
    error(ErrorCode::NotFound, "no such permission for this app")
}

fn not_linkable(why: &str) -> WireError {
    error(ErrorCode::NotLinkable, why)
}

fn failed(e: IdentityError) -> WireError {
    error(ErrorCode::IdentityUnavailable, e.to_string())
}

fn folder_scope(folder: &Folder) -> Scope {
    Scope {
        kind: ScopeKind::Folder,
        id: folder.id(),
        label: folder.name.clone(),
    }
}

/// The two grants web access stands for: fetch on the web without asking,
/// and act on any site asking first.
fn web_grants() -> [(Effect, Scope, bool); 2] {
    let scope = |kind, label: &str| Scope {
        kind,
        id: ANY.into(),
        label: label.into(),
    };
    let fetch = Effect::IngestsUntrustedContent;
    [
        (fetch, scope(ScopeKind::Web, "The web"), false),
        (
            Effect::ActsOutward,
            scope(ScopeKind::Site, "Any site"),
            true,
        ),
    ]
}

fn on_the_web(held: &Held) -> bool {
    matches!(held.scope.kind, ScopeKind::Web | ScopeKind::Site)
}

impl Permissions {
    /// The path to show the person: from the home folder where it is
    /// inside it.
    fn shown(&self, path: &str) -> String {
        let home = self.0.permissions.home.lock().ok().and_then(|h| h.clone());
        let inside =
            home.and_then(|home| Path::new(path).strip_prefix(home).ok().map(PathBuf::from));
        match inside {
            Some(rest) => format!("~/{}", rest.display()),
            None => path.to_string(),
        }
    }

    fn list(&self, open: &mut Open, manifest: &Manifest) -> Listed {
        let app = manifest.id.as_str();
        let folders: Vec<Folder> = open
            .folders
            .iter()
            .filter(|f| f.app == app)
            .cloned()
            .collect();
        let places = self.places();
        let folders = folders
            .iter()
            .map(|f| LinkedFolder {
                id: f.id(),
                name: f.name.clone(),
                path: self.shown(&f.path),
                access: f.access,
                // Judged and opened afresh: a drive may be unplugged since,
                // or the folder moved away or swapped for a link.
                reachable: open.handle(&places, f).is_some(),
            })
            .collect();
        let named = manifest.capabilities.agents.as_ref();
        let kits = named.map(|a| a.kits.as_slice()).unwrap_or_default();
        let switch = |kit: &String| KitSwitch {
            kit: kit.clone(),
            state: open
                .switches
                .get(&(app.to_string(), kit.clone()))
                .copied()
                .unwrap_or(KitState::NotAsked),
        };
        let kits = kits.iter().filter(|kit| *kit != FILES_KIT).map(switch);
        let always = open.grants.iter().filter(|g| g.app == app && g.remembered);
        let always = always.map(|g| RememberedApproval {
            id: format!("approval-{}", g.n),
            effect: Some(g.effect.clone()),
            scope: Some(g.scope.clone()),
            remember: Remember::Always,
            session: None,
        });
        let session = open.approvals.iter().filter(|a| a.app == app);
        let session = session.map(|a| RememberedApproval {
            id: format!("approval-s{}", a.n),
            effect: Some(a.effect.clone()),
            scope: Some(a.scope.clone()),
            remember: Remember::Session,
            session: Some(a.session.clone()),
        });
        Listed {
            app: AppId::from(app),
            folders,
            kits: kits.collect(),
            approvals: always.chain(session).collect(),
        }
    }

    fn link(&self, open: &mut Open, app: &str, link: LinkFolder) -> Result<(), WireError> {
        if link.access == FolderAccess::Unrecognized {
            return Err(error(ErrorCode::BadRequest, "no such folder access"));
        }
        // Resolved, judged, opened and confirmed before anything is written.
        let cannot = "This folder cannot be opened, so it cannot be linked.";
        let found = folder::opened(&self.places(), Path::new(&link.path), None);
        let (real, dir) = found.map_err(|refused| match refused {
            Refused::Unopenable => not_linkable(cannot),
            Refused::Place(why) => not_linkable(why),
        })?;
        let path = real.to_string_lossy().into_owned();
        let write = Effect::ModifiesData;
        let writes =
            |g: &Held, scope: &Scope| g.app == app && g.scope == *scope && g.effect == write;

        if let Some(at) = open
            .folders
            .iter()
            .position(|f| f.app == app && f.path == path)
        {
            // Linked already: its access changes, its id and name stay.
            let folder = open.folders[at].clone();
            let scope = folder_scope(&folder);
            match link.access {
                FolderAccess::Read => open
                    .revoke(&self.0, |g| writes(g, &scope))
                    .map_err(failed)?,
                _ if open.grants.iter().any(|g| writes(g, &scope)) => {}
                _ => {
                    let on = Some(folder.resource);
                    self.issue_in(open, app, &write, &scope, on, (true, false))
                        .map_err(failed)?;
                }
            }
            open.store
                .set_access(folder.n, link.access)
                .map_err(internal)?;
            open.folders[at].access = link.access;
            open.handles.insert(folder.n, dir);
            return Ok(());
        }

        // The person's key signs the grants: without it nothing is written.
        let (owner, _) = self.0.person.signer().map_err(failed)?;
        let resources = self.0.resources(&owner).map_err(failed)?;
        let now_ms = self.0.person.now() * 1000;
        let resource = resources
            .alone(app, kind::FOLDER, &path, now_ms)
            .map_err(internal)?;
        let base = real
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        // Names are how files are addressed, so each is unique in the app.
        let taken = |name: &str| open.folders.iter().any(|f| f.app == app && f.name == name);
        let name = (1..)
            .map(|n| match n {
                1 => base.clone(),
                n => format!("{base} {n}"),
            })
            .find(|name| !taken(name))
            .unwrap_or_default();
        let mut folder = Folder {
            n: 0,
            app: app.to_string(),
            name,
            path,
            access: link.access,
            resource,
        };
        open.store.add_folder(&mut folder).map_err(internal)?;
        let scope = folder_scope(&folder);
        let on = Some(resource);
        let mut issued = self.issue_in(
            open,
            app,
            &Effect::ReadsPrivateData,
            &scope,
            on,
            (false, false),
        );
        if issued.is_ok() && link.access == FolderAccess::ReadWrite {
            issued = self.issue_in(open, app, &write, &scope, on, (true, false));
        }
        open.handles.insert(folder.n, dir);
        open.folders.push(folder.clone());
        if let Err(e) = issued {
            // Half a link is no link: take back what was recorded.
            let _ = self.unlink(open, &folder);
            return Err(failed(e));
        }
        Ok(())
    }

    fn unlink(&self, open: &mut Open, folder: &Folder) -> Result<(), WireError> {
        let scope = folder_scope(folder);
        let app = folder.app.clone();
        open.revoke(&self.0, |g| {
            g.app == app && g.scope.kind == scope.kind && g.scope.id == scope.id
        })
        .map_err(failed)?;
        open.store.remove_folder(folder.n).map_err(internal)?;
        open.folders.retain(|f| f.n != folder.n);
        open.handles.remove(&folder.n);
        open.approvals
            .retain(|a| !(a.app == app && super::same(&a.scope, &scope)));
        if let Ok(Some(owner)) = self.0.person.peek() {
            if let Ok(resources) = self.0.resources(&owner) {
                let _ = resources.remove(&folder.resource);
            }
        }
        Ok(())
    }

    fn switch(&self, open: &mut Open, app: &str, kit: &str, on: bool) -> Result<(), WireError> {
        if kit == WEB_KIT {
            let mine = |g: &Held| g.app == app && on_the_web(g);
            if !on {
                open.revoke(&self.0, mine).map_err(failed)?;
                open.approvals
                    .retain(|a| !(a.app == app && a.scope.kind == ScopeKind::Site));
            } else if !open.grants.iter().any(mine) {
                for (effect, scope, ask_first) in web_grants() {
                    let issued =
                        self.issue_in(open, app, &effect, &scope, None, (ask_first, false));
                    if let Err(e) = issued {
                        let _ = open.revoke(&self.0, mine);
                        return Err(failed(e));
                    }
                }
            }
        }
        let state = match on {
            true => KitState::On,
            false => KitState::Off,
        };
        open.store
            .set_switch(app, kit, Some(state))
            .map_err(internal)?;
        open.switches
            .insert((app.to_string(), kit.to_string()), state);
        Ok(())
    }

    fn revoke(
        &self,
        open: &mut Open,
        manifest: &Manifest,
        what: Revocable,
    ) -> Result<(), WireError> {
        let app = manifest.id.as_str();
        match what {
            Revocable::Folder(id) => {
                let found = open.folders.iter().find(|f| f.app == app && f.id() == id);
                let folder = found.cloned().ok_or_else(not_found)?;
                self.unlink(open, &folder)
            }
            Revocable::Kit(kit) => {
                let known = KITS.contains(&kit.as_str()) && kit != FILES_KIT;
                if !known || authorize_kit(manifest, &kit).is_err() {
                    return Err(not_found());
                }
                self.switch(open, app, &kit, false)
            }
            Revocable::Approval(id) => {
                let before = open.approvals.len();
                open.approvals
                    .retain(|a| !(a.app == app && format!("approval-s{}", a.n) == id));
                if open.approvals.len() < before {
                    return Ok(());
                }
                let mine =
                    |g: &Held| g.app == app && g.remembered && format!("approval-{}", g.n) == id;
                if !open.grants.iter().any(mine) {
                    return Err(not_found());
                }
                open.revoke(&self.0, mine).map_err(failed)
            }
        }
    }

    /// The shell approved `manifest`, perhaps naming fewer kits than the
    /// one before it: the app keeps nothing for a kit it no longer names.
    pub fn approved(&self, manifest: &Manifest) -> Result<(), WireError> {
        let mut kept = self.open().map_err(failed)?;
        self.narrow(kept.as_mut().expect("opened above"), manifest)
    }

    /// What `approved` does, under the permissions lock its caller holds.
    pub(super) fn narrow(&self, open: &mut Open, manifest: &Manifest) -> Result<(), WireError> {
        let app = manifest.id.as_str();
        let named = |kit: &str| authorize_kit(manifest, kit).is_ok();
        if !named(FILES_KIT) {
            let folders: Vec<Folder> = open
                .folders
                .iter()
                .filter(|f| f.app == app)
                .cloned()
                .collect();
            for folder in folders {
                self.unlink(open, &folder)?;
            }
        }
        if !named(WEB_KIT) {
            open.revoke(&self.0, |g| g.app == app && on_the_web(g))
                .map_err(failed)?;
        }
        let dropped: Vec<String> = open
            .switches
            .keys()
            .filter(|(a, kit)| a == app && !named(kit))
            .map(|(_, kit)| kit.clone())
            .collect();
        for kit in dropped {
            open.store.set_switch(app, &kit, None).map_err(internal)?;
            open.switches.remove(&(app.to_string(), kit));
        }
        Ok(())
    }

    /// The newest manifest the shell approved for `app`.
    fn manifest_of(&self, app: &str) -> Result<Manifest, WireError> {
        let approved = self
            .0
            .approved
            .as_ref()
            .map(|a| a.manifests())
            .transpose()?;
        let found = approved.and_then(|all| all.into_iter().find(|m| m.id == app));
        found.ok_or_else(|| error(ErrorCode::NotFound, "no such app"))
    }

    /// Judged under the manifest current when the grant is made: the kit
    /// check and the link or switch happen under the permissions lock, as
    /// a manifest's replacement narrows under it. A grant racing an
    /// approval that drops its kit is refused or dropped with the kit.
    ///
    /// Lock order: the permissions memory, then the approved apps' store.
    /// Approving a manifest records it before it takes the permissions
    /// lock to narrow, and never holds the store while it does.
    fn grant(&self, request: GrantPermission) -> Result<Reply, WireError> {
        self.at(super::Point::Waiting);
        let mut kept = self.open().map_err(failed)?;
        let open = kept.as_mut().expect("opened above");
        let manifest = self.manifest_of(request.app.as_str())?;
        authorize_kit(&manifest, request.grant.kit())?;
        if request.session.is_some() || request.expires_at.is_some() {
            let message = "this engine grants neither for one session nor until a time yet";
            return Err(error(ErrorCode::Unsupported, message));
        }
        self.at(super::Point::Judged);
        match request.grant {
            Grantable::Folder(link) => self.link(open, &manifest.id, link)?,
            Grantable::Kit(kit) if kit == FILES_KIT => {
                let message = "the files kit is granted by linking a folder";
                return Err(error(ErrorCode::BadRequest, message));
            }
            Grantable::Kit(kit) if !KITS.contains(&kit.as_str()) => {
                return Err(error(ErrorCode::BadRequest, "no such kit"));
            }
            Grantable::Kit(kit) => self.switch(open, &manifest.id, &kit, true)?,
        }
        Ok(Reply::Permissions(Box::new(self.list(open, &manifest))))
    }

    /// Answer one `permissions.*` call for `caller` (`None` is the shell).
    pub fn answer(&self, caller: Option<&Manifest>, call: Call) -> Result<Reply, WireError> {
        // Only the window grants and revokes, whoever asks here.
        let shell_only = matches!(call, Call::PermissionsGrant(_) | Call::PermissionsRevoke(_));
        if let Some(app) = caller.filter(|_| shell_only) {
            let message = format!("app {} may not call {}", app.id, call.method());
            return Err(error(ErrorCode::CapabilityDenied, message));
        }
        match call {
            Call::PermissionsGrant(request) => self.grant(request),
            Call::PermissionsList(request) => {
                let manifest = match (&request.app, caller) {
                    (Some(app), _) => self.manifest_of(app.as_str())?,
                    (None, Some(own)) => own.clone(),
                    (None, None) => return Err(error(ErrorCode::BadRequest, "name the app")),
                };
                let mut kept = self.open().map_err(failed)?;
                let open = kept.as_mut().expect("opened above");
                Ok(Reply::Permissions(Box::new(self.list(open, &manifest))))
            }
            Call::PermissionsRevoke(request) => {
                // Another app's permissions, and an app the engine never
                // approved, answer as if they did not exist.
                // Judged under the lock too, as `grant` is.
                let mut kept = self.open().map_err(failed)?;
                let open = kept.as_mut().expect("opened above");
                let manifest = self
                    .manifest_of(request.app.as_str())
                    .map_err(|_| not_found())?;
                self.revoke(open, &manifest, request.permission)?;
                Ok(Reply::Done {})
            }
            // Nothing mints a person's token for a permission request yet
            // (the SDK's open points), so none can be verified: every
            // request is refused, and nothing is shown or recorded.
            Call::PermissionsRequest(_) => {
                let message = "Asking the person for a permission needs a user action.";
                Err(error(ErrorCode::MissingUserAction, message))
            }
            other => Err(error(
                ErrorCode::UnknownMethod,
                format!("this engine does not serve {} yet", other.method()),
            )),
        }
    }
}

fn internal(e: rusqlite::Error) -> WireError {
    error(
        ErrorCode::Internal,
        format!("could not record the permission: {e}"),
    )
}
