// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the person lets an app's agent sessions reach (design, "Addition
//! three: grants"): linked folders, kit switches and remembered approvals.
//!
//! Each is a grant of the identity library, from the person to the app, on
//! a resource the person owns:
//!
//! | Thing | Grants |
//! |---|---|
//! | A folder linked for reading | read on the folder |
//! | A folder linked for reading and writing | read, and write marked "ask first" |
//! | Web access on | fetch on the web, and act on any site marked "ask first" |
//! | "Always allow" on an approval | the same grant again, without "ask first" |
//!
//! "Allow for this chat" is a session approval: held in memory for that
//! session only, gone when the session is purged, and never a grant. It
//! answers a standing grant's "ask first" through the check function's own
//! `approved`, so it allows nothing once that grant is revoked, and one
//! given after the revoke is not carried over to a grant made later.
//! "Always" renews only a grant that is not revoked.
//!
//! Everything is read from `registry.db` once, when the service is first
//! used. A check after that is the identity check function over grants,
//! verified chains and resources already in memory: it reads nothing from
//! disk.

#[cfg(test)]
mod at_once;
mod folder;
pub mod places;
mod store;
mod wire;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use id_check::{ChainCache, Context, Decision, Request};
use id_core::PrincipalId;
use id_grants::{Action, Grant, GrantId};
use id_resource::{ResourceId, Selector};
use isonomic_proto::agents::kits::{Effect, GrantAnswer, HeldGrant, Remember, Scope};
use isonomic_proto::agents::{AppId, SessionId};

use crate::person::IdentityError;
use crate::world::CapsuleWorld;
use crate::Inner;
pub use places::Places;
use store::{word, Folder, Held, Store, Switches};

/// The scope id of a grant that covers every scope of its kind.
pub const ANY: &str = "*";

/// One "allow for this chat".
struct SessionApproval {
    n: u64,
    session: SessionId,
    app: String,
    effect: Effect,
    scope: Scope,
}

/// The service's memory, filled from the database when first used.
struct Open {
    store: Store,
    folders: Vec<Folder>,
    grants: Vec<Held>,
    switches: Switches,
    /// Every revoked grant, as `identity/revoked` lists them.
    revoked: BTreeSet<GrantId>,
    principals: HashMap<String, PrincipalId>,
    approvals: Vec<SessionApproval>,
    next_approval: u64,
    /// Each linked folder, held open.
    handles: HashMap<i64, Arc<cap_std::fs::Dir>>,
}

/// What the identity service keeps for permissions.
pub(crate) struct State {
    places: Mutex<Places>,
    /// The person's home folder, resolved, for the paths shown to them.
    home: Mutex<Option<std::path::PathBuf>>,
    open: Mutex<Option<Open>>,
    chains: ChainCache,
    /// Called at each point of a grant, to interleave one in tests.
    #[cfg(test)]
    hook: Mutex<Option<Hook>>,
}

/// The points of a grant a test can stop at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Point {
    /// About to take the permissions lock.
    Waiting,
    /// Under the lock, the kit judged against the current manifest.
    Judged,
}

#[cfg(test)]
type Hook = Arc<dyn Fn(Point) + Send + Sync>;

impl State {
    pub(crate) fn new(capsule: &std::path::Path) -> Self {
        Self {
            places: Mutex::new(Places::new(capsule, None)),
            home: Mutex::new(None),
            open: Mutex::new(None),
            chains: ChainCache::new(),
            #[cfg(test)]
            hook: Mutex::new(None),
        }
    }

    pub(crate) fn set_home(&self, capsule: &std::path::Path, home: &std::path::Path) {
        *self.places.lock().unwrap_or_else(|p| p.into_inner()) = Places::new(capsule, Some(home));
        let real = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        *self.home.lock().unwrap_or_else(|p| p.into_inner()) = Some(real);
    }

    /// The person's ID changed: read everything again when next used.
    pub(crate) fn forget(&self) {
        *self.open.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// The permissions of one Capsule. Cheap to clone.
#[derive(Clone)]
pub struct Permissions(pub(crate) Arc<Inner>);

/// The identity library's action for an effect: read or write for a file,
/// execute for a command, fetch for the web, act for a page action.
fn action_of(effect: &Effect) -> Option<Action> {
    let name = match effect {
        Effect::ReadsPrivateData => "read",
        Effect::ModifiesData => "write",
        Effect::ExecutesCode => "execute",
        Effect::IngestsUntrustedContent => "fetch",
        Effect::ActsOutward => "act",
        _ => return None,
    };
    Action::new(name).ok()
}

fn covers(grant: &Scope, scope: &Scope) -> bool {
    grant.kind == scope.kind && (grant.id == ANY || grant.id == scope.id)
}

fn same(a: &Scope, b: &Scope) -> bool {
    a.kind == b.kind && a.id == b.id
}

fn saved(e: impl std::fmt::Display) -> IdentityError {
    IdentityError::Save(e.to_string())
}

impl Open {
    fn principal(&mut self, inner: &Inner, app: &str) -> Option<PrincipalId> {
        if let Some(found) = self.principals.get(app) {
            return Some(found.clone());
        }
        let found = inner.apps.principal(app)?;
        self.principals.insert(app.to_string(), found.clone());
        Some(found)
    }

    /// Whether one of `app`'s grants for `effect` that is not revoked
    /// passes `on`. "Always" renews only such a grant: one revoked, also
    /// one whose row could not be removed, comes back only when the person
    /// grants it again.
    fn live(&self, app: &str, effect: &Effect, on: impl Fn(&Held) -> bool) -> bool {
        self.grants.iter().any(|g| {
            g.app == app && g.effect == *effect && !self.revoked.contains(&g.grant.id()) && on(g)
        })
    }

    /// Before a grant for `effect` on `scope` is added: forget the session
    /// approvals it would cover that no grant still backs, answers that
    /// came after the grant they were asked under was revoked. The new
    /// grant starts with none of them.
    fn drop_unbacked(&mut self, app: &str, effect: &Effect, scope: &Scope) {
        let (grants, revoked) = (&self.grants, &self.revoked);
        let backed = |a: &SessionApproval| {
            grants.iter().any(|g| {
                g.app == a.app
                    && g.effect == a.effect
                    && covers(&g.scope, &a.scope)
                    && !revoked.contains(&g.grant.id())
            })
        };
        self.approvals.retain(|a| {
            !(a.app == app && a.effect == *effect && covers(scope, &a.scope)) || backed(a)
        });
    }

    /// Put back grants a failed revoke took out, in their order.
    fn restore(&mut self, out: Vec<Held>) {
        self.grants.extend(out);
        self.grants.sort_by_key(|g| g.n);
    }

    /// Revoke the standing grants `gone` picks: recorded as revoked first,
    /// then forgotten, with the session approvals that rested on them.
    fn revoke(&mut self, inner: &Inner, gone: impl Fn(&Held) -> bool) -> Result<(), IdentityError> {
        let (out, kept): (Vec<Held>, Vec<Held>) = self.grants.drain(..).partition(|g| gone(g));
        self.grants = kept;
        let ids: Vec<GrantId> = out.iter().map(|g| g.grant.id()).collect();
        let numbers: Vec<i64> = out.iter().map(|g| g.n).collect();
        if let Err(e) = inner.apps.revoke(&ids) {
            // Nothing is forgotten that is not recorded as revoked.
            self.restore(out);
            return Err(saved(e));
        }
        // Recorded as revoked: from here on every check says so, whatever
        // happens to the rows.
        self.revoked.extend(ids);
        if let Err(e) = self.store.remove_grants(&numbers) {
            // The rows are still there, so the grants stay listed, and a
            // second revoke removes them. They allow nothing meanwhile.
            self.restore(out);
            return Err(saved(e));
        }
        let grants = &self.grants;
        // An approval a revoked grant covered goes, even when another grant
        // still covers its scope: the person asks again there.
        let on = |g: &Held, a: &SessionApproval| {
            g.app == a.app && g.effect == a.effect && covers(&g.scope, &a.scope)
        };
        self.approvals
            .retain(|a| !out.iter().any(|g| on(g, a)) && grants.iter().any(|g| on(g, a)));
        Ok(())
    }
}

impl Permissions {
    /// The service's memory, read from the database the first time.
    fn open(&self) -> Result<MutexGuard<'_, Option<Open>>, IdentityError> {
        let state = &self.0.permissions;
        let mut kept = state.open.lock().unwrap_or_else(|p| p.into_inner());
        if kept.is_none() {
            let db = self.0.person.root().join("registry.db");
            let store = Store::open(&db).map_err(saved)?;
            let (folders, grants, switches) = store.load().map_err(saved)?;
            // Nothing is opened, so no grant is honoured, while the revoked
            // list cannot be read.
            let revoked = self.0.apps.revoked().map_err(crate::revoked_unreadable)?;
            *kept = Some(Open {
                store,
                folders,
                grants,
                switches,
                revoked,
                principals: HashMap::new(),
                approvals: Vec::new(),
                next_approval: 0,
                handles: HashMap::new(),
            });
        }
        Ok(kept)
    }

    fn with<R>(&self, f: impl FnOnce(&mut Open) -> R) -> Result<R, IdentityError> {
        let mut kept = self.open()?;
        let open = kept.as_mut().expect("opened above");
        Ok(f(open))
    }

    #[cfg(test)]
    fn at(&self, point: Point) {
        let hook = self.0.permissions.hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(point);
        }
    }

    #[cfg(not(test))]
    fn at(&self, _: Point) {}

    fn places(&self) -> Places {
        let places = &self.0.permissions.places;
        places.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Issue one standing grant from the person to `app`: `effect` on
    /// `scope`. The resource is `on`, or the one recorded for the scope
    /// (its kind and id), made if there is none. Needs the person's key.
    pub fn issue(
        &self,
        app: &str,
        effect: &Effect,
        scope: &Scope,
        ask_first: bool,
    ) -> Result<(), IdentityError> {
        let mut kept = self.open()?;
        let open = kept.as_mut().expect("opened above");
        self.issue_in(open, app, effect, scope, None, (ask_first, false))
    }

    /// Revoke `app`'s standing grants on `scope`, whatever their effect,
    /// with the session approvals that rested on them.
    pub fn revoke_on(&self, app: &str, scope: &Scope) -> Result<(), IdentityError> {
        let mut kept = self.open()?;
        let open = kept.as_mut().expect("opened above");
        let on = |g: &Held| g.app == app && g.scope.kind == scope.kind && g.scope.id == scope.id;
        open.revoke(&self.0, on)
    }

    fn issue_in(
        &self,
        open: &mut Open,
        app: &str,
        effect: &Effect,
        scope: &Scope,
        on: Option<ResourceId>,
        (ask_first, remembered): (bool, bool),
    ) -> Result<(), IdentityError> {
        let inner = &self.0;
        let action = action_of(effect).ok_or_else(|| saved("no such effect"))?;
        // An approval never outlives its grant (see `Open::live`).
        if remembered
            && !open.live(app, effect, |g| {
                same(&g.scope, scope) && Some(g.resource) == on
            })
        {
            return Err(saved("no grant that is not revoked stands on this scope"));
        }
        open.drop_unbacked(app, effect, scope);
        let (owner, signer) = inner.person.signer()?;
        let recipient = inner.apps.ensure_principal(&inner.person, &owner, app)?;
        let resource = match on {
            Some(resource) => resource,
            None => {
                let now_ms = inner.person.now() * 1000;
                let kind = word(&scope.kind);
                let resources = inner.resources(&owner)?;
                resources
                    .alone(app, &kind, &scope.id, now_ms)
                    .map_err(saved)?
            }
        };
        let mut grant = Grant::from_owner(owner, recipient, Selector::One(resource), [action]);
        if ask_first {
            grant = grant.asking_first();
        }
        let grant = grant
            .sign(&signer)
            .map_err(|e| IdentityError::KeyStore(format!("{e:?}")))?;
        let mut held = Held {
            n: 0,
            app: app.to_string(),
            effect: effect.clone(),
            scope: scope.clone(),
            ask_first,
            remembered,
            resource,
            grant,
        };
        // Persist, then publish.
        open.store.add_grant(&mut held).map_err(saved)?;
        open.grants.push(held);
        Ok(())
    }

    /// Which effects on which scopes a session can use at all: the app's
    /// standing grants, and the session's approvals that rest on one.
    pub fn held(&self, app: &AppId, session: &SessionId) -> Vec<HeldGrant> {
        let listed = self.with(|open| {
            // A grant recorded as revoked whose row could not be removed
            // is still listed for the person, and no session holds it.
            let revoked = &open.revoked;
            let standing = open
                .grants
                .iter()
                .filter(|g| g.app == app.as_str() && !revoked.contains(&g.grant.id()));
            let mut out: Vec<HeldGrant> = standing
                .clone()
                .map(|g| HeldGrant {
                    effect: g.effect.clone(),
                    scope: g.scope.clone(),
                    ask_first: g.ask_first,
                })
                .collect();
            for a in &open.approvals {
                let backed = standing
                    .clone()
                    .any(|g| g.effect == a.effect && covers(&g.scope, &a.scope));
                if a.session == *session && a.app == app.as_str() && backed {
                    out.push(HeldGrant {
                        effect: a.effect.clone(),
                        scope: a.scope.clone(),
                        ask_first: false,
                    });
                }
            }
            out
        });
        listed.unwrap_or_default()
    }

    /// Allow, ask, or deny with a reason: the identity check function's
    /// three answers, for `effect` on `scope`. Asked by the host to decide
    /// whether to ask, and again by a service at the moment it acts.
    pub fn check(
        &self,
        app: &AppId,
        session: &SessionId,
        effect: &Effect,
        scope: &Scope,
    ) -> GrantAnswer {
        let deny = || GrantAnswer::Deny(format!("No permission covers {}.", scope.label));
        let inner = &self.0;
        let (Some(action), Ok(Some(owner))) = (action_of(effect), inner.person.peek()) else {
            return deny();
        };
        let Ok(resources) = inner.resources(&owner) else {
            return deny();
        };
        let now = inner.person.now();
        let answer = self.with(|open| {
            let Some(principal) = open.principal(inner, app.as_str()) else {
                return deny();
            };
            let approved = open.approvals.iter().any(|a| {
                a.session == *session
                    && a.app == app.as_str()
                    && a.effect == *effect
                    && same(&a.scope, scope)
            });
            let world = CapsuleWorld {
                logs: inner.person.logs(),
                resources: &resources,
                revoked: &open.revoked,
            };
            let mut context = Context::at(now);
            // A person approved exactly this use, for this session.
            context.approved = approved;
            let mut ask = false;
            let covering = open.grants.iter().filter(|g| {
                g.app == app.as_str() && g.effect == *effect && covers(&g.scope, scope)
            });
            for held in covering {
                let request = Request {
                    principal: &principal,
                    action: &action,
                    resource: &held.resource,
                    proof: std::slice::from_ref(&held.grant),
                    context: context.clone(),
                };
                match inner.permissions.chains.check(&request, &world) {
                    Decision::Allow(_) => return GrantAnswer::Allow,
                    Decision::Ask(_) => ask = true,
                    Decision::Deny(_) => {}
                }
            }
            if ask {
                GrantAnswer::Ask
            } else {
                deny()
            }
        });
        answer.unwrap_or_else(|_| deny())
    }

    /// A person approved with "this session" or "always"; the caller has
    /// verified the person's token. `Once` changes nothing. "Always" is
    /// the same grant issued again without "ask first", and is kept only
    /// where a grant on exactly that scope already stands: a scope covered
    /// by a grant on every scope of its kind (a site) is never remembered
    /// for longer than the session.
    pub fn remember(
        &self,
        app: &AppId,
        session: &SessionId,
        effect: &Effect,
        scope: &Scope,
        how: &Remember,
    ) {
        let _ = self.open().map(|mut kept| {
            let open = kept.as_mut().expect("opened above");
            match how {
                // One approval per session, app, effect and scope, so
                // revoking it by id ends it.
                Remember::Session
                    if open.approvals.iter().any(|a| {
                        a.session == *session
                            && a.app == app.as_str()
                            && a.effect == *effect
                            && same(&a.scope, scope)
                    }) => {}
                Remember::Session => {
                    open.next_approval += 1;
                    open.approvals.push(SessionApproval {
                        n: open.next_approval,
                        session: session.clone(),
                        app: app.as_str().to_string(),
                        effect: effect.clone(),
                        scope: scope.clone(),
                    });
                }
                Remember::Always => {
                    let standing = open.grants.iter().find(|g| {
                        g.app == app.as_str() && g.effect == *effect && same(&g.scope, scope)
                    });
                    if let Some(on) = standing.map(|g| g.resource) {
                        let how = (false, true);
                        let _ = self.issue_in(open, app.as_str(), effect, scope, Some(on), how);
                    }
                }
                _ => {}
            }
        });
    }

    /// These sessions were purged: their approvals go with them.
    pub fn forget(&self, sessions: &[SessionId]) {
        let _ = self.with(|open| open.approvals.retain(|a| !sessions.contains(&a.session)));
    }

    /// The linked folder `id` of `app`, held open, for the service that
    /// reads and changes files in it. Judged again on every call: a folder
    /// moved away or swapped for a link yields nothing.
    pub fn folder(&self, app: &str, id: &str) -> Option<Arc<cap_std::fs::Dir>> {
        let places = self.places();
        let found = self.with(|open| {
            let folder = open.folders.iter().find(|f| f.app == app && f.id() == id)?;
            open.handle(&places, &folder.clone())
        });
        found.ok().flatten()
    }
}
