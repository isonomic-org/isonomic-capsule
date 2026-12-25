// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The person's Isonomic ID (isonomic-sdk request R7, step 1), served to the
//! window as `identity.get`.
//!
//! The ID is made the first time it is asked for, from the computer's key store,
//! and kept in the Capsule (`person`). On a computer without a Mac key store
//! (Linux, in CI and development) it is unavailable, in plain words; tests
//! give it the identity library's in-memory store instead.

pub mod approvals;
pub mod apps;
mod backup_key;
pub mod check;
pub mod directory;
mod email;
mod files;
pub mod kit;
mod kit_calls;
mod kit_reply;
mod kit_status;
mod misses;
pub mod permissions;
mod person;
pub mod recovery;
pub mod resources;
pub mod secret;
pub mod store_choice;
mod vault_keys;
mod wallet;
pub mod words;
pub use backup_key::BackupSeal;
pub mod world;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use broker::agents::BoxFuture;
use isonomic_proto::identity::Identity;
use isonomic_proto::{ErrorCode, WireError};

pub use person::{AccountKeys, WalletAsk, WalletLogs, WalletLogsError};
pub use person::{Backend, EmailError, IdentityError, LinkError, OpenBackend, Person};
pub use wallet::WalletAddress;

/// What a person reads when this computer cannot make an ID.
pub const NO_KEY_STORE: &str =
    "Isonomic IDs are made with your computer's key store, and this computer has none Isonomic can use.";

pub use vault_keys::VaultKeyStore;

/// The backend the engine uses: the computer's key store, or none.
///
/// On Linux that is the desktop's secret service (GNOME Keyring, KWallet
/// and the like) on the session bus the engine was started with: the
/// ID's keys are made here and kept there ([`VaultKeyStore`]), under the
/// same service and account names as on a Mac. It is opened when the ID
/// is first needed, not at the engine's start.
pub fn system_backend() -> OpenBackend {
    #[cfg(target_os = "macos")]
    {
        Box::new(|| {
            Ok(Backend {
                keys: Arc::new(id_keys::MacKeyStore::new()),
                secrets: Arc::new(vault::Keychain::IDENTITY),
            })
        })
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(|| {
            let address = std::env::var(vault::BUS_ADDRESS_ENV).unwrap_or_default();
            secret_service_backend(&address)
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Box::new(|| Err(NO_KEY_STORE.to_string()))
    }
}

/// The ID's stores in the desktop's secret service at `address`: or, with
/// no session bus or no secret service answering there,
/// [`NO_KEY_STORE`] and why.
#[cfg(target_os = "linux")]
pub fn secret_service_backend(address: &str) -> Result<Backend, String> {
    if address.trim().is_empty() {
        return Err(format!(
            "{NO_KEY_STORE} (no session bus: {} is not set)",
            vault::BUS_ADDRESS_ENV
        ));
    }
    let service = vault::SecretService::open_under(
        address,
        vault::Keychain::IDENTITY,
        vault::Waits::default(),
    )
    .map_err(|e| format!("{NO_KEY_STORE} (the desktop's secret service did not answer: {e})"))?;
    let secrets: Arc<dyn vault::Vault> = Arc::new(service);
    Ok(Backend {
        keys: Arc::new(VaultKeyStore::new(Arc::clone(&secrets))),
        secrets,
    })
}

/// The identity library's in-memory stores, for tests: an ID made with it
/// lasts only while the process does, though its log stays in the Capsule.
pub fn memory_backend() -> OpenBackend {
    let keys: Arc<dyn id_keys::KeyStore> = Arc::new(id_keys::MemoryKeyStore::new());
    let secrets: Arc<dyn vault::Vault> = Arc::new(vault::MemoryVault::default());
    Box::new(move || {
        Ok(Backend {
            keys: Arc::clone(&keys),
            secrets: Arc::clone(&secrets),
        })
    })
}

/// The person's Isonomic ID, and apps' IDs and grants, for the broker.
#[derive(Clone)]
pub struct IdentityService(Arc<Inner>);

struct Inner {
    person: Person,
    apps: apps::AppIds,
    /// Opened once the person's ID exists: the person owns every resource.
    /// Reopened if the person's ID changes (a restore from a recovery kit).
    resources: Mutex<Option<Arc<resources::Resources>>>,
    /// Every approved app, for the grants that follow the person's ID.
    approved: Option<Arc<broker::Apps>>,
    /// Verified chains, so a warm check is a lookup.
    chains: id_check::ChainCache,
    /// Each app's ID and grants, as last read; dropped on every change.
    held: Mutex<HashMap<String, Arc<Held>>>,
    /// Every revoked grant, as last read; dropped on every change.
    revoked: Mutex<Option<Arc<BTreeSet<id_grants::GrantId>>>>,
    /// Linked folders, kit switches and remembered approvals.
    permissions: permissions::State,
    /// What apps asked for and have no grant for (`misses`).
    misses: misses::Misses,
}

struct Held {
    principal: id_core::PrincipalId,
    grants: Vec<id_grants::SignedGrant>,
}

/// What the fast path of a check found.
enum Checked {
    Allowed,
    Refused(WireError),
    /// The app has no grants, or a resource is missing: issue them first.
    NeedsGrants,
}

impl IdentityService {
    pub fn new(person: Person) -> Self {
        Self(Arc::new(Inner {
            apps: apps::AppIds::new(person.root()),
            permissions: permissions::State::new(person.root()),
            person,
            resources: Mutex::new(None),
            approved: None,
            chains: id_check::ChainCache::new(),
            held: Mutex::new(HashMap::new()),
            revoked: Mutex::new(None),
            misses: misses::Misses::default(),
        }))
    }

    /// Issue grants to the apps approved before the person's ID existed,
    /// or before apps got grants at all (`fill_in`).
    pub fn with_apps(self, approved: Arc<broker::Apps>) -> Self {
        let inner = Arc::try_unwrap(self.0).unwrap_or_else(|_| panic!("set up before use"));
        Self(Arc::new(Inner {
            approved: Some(approved),
            ..inner
        }))
    }

    /// The person's home folder: it and the private places in it can never
    /// be linked, and a linked folder inside it is shown from there.
    pub fn with_home(self, home: &std::path::Path) -> Self {
        self.0.permissions.set_home(self.0.person.root(), home);
        self
    }

    /// Linked folders, kit switches and remembered approvals: the grants
    /// trait the agents host checks, and the `permissions` calls.
    pub fn permissions(&self) -> permissions::Permissions {
        permissions::Permissions(Arc::clone(&self.0))
    }

    /// Give every approved app without grants its ID and grants. Safe to
    /// repeat; does nothing while the person has no ID. Returns how many
    /// apps were given grants.
    pub fn fill_in(&self) -> Result<usize, IdentityError> {
        self.0.fill_in()
    }
}

impl Inner {
    fn resources(
        &self,
        owner: &id_core::PrincipalId,
    ) -> Result<Arc<resources::Resources>, IdentityError> {
        let mut kept = self.resources.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(r) = kept.as_ref().filter(|r| r.owner() == owner) {
            return Ok(Arc::clone(r));
        }
        let db = self.person.root().join("registry.db");
        let opened = resources::Resources::open(&db, owner.clone())
            .map_err(|e| IdentityError::Save(e.to_string()))?;
        let opened = Arc::new(opened);
        *kept = Some(Arc::clone(&opened));
        Ok(opened)
    }

    /// Forget everything read about apps and grants: the person's ID
    /// changed.
    pub(crate) fn forget(&self) {
        self.held.lock().unwrap_or_else(|p| p.into_inner()).clear();
        *self.revoked.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *self.resources.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.permissions.forget();
        self.misses.changed();
    }

    fn granted(&self, manifest: &isonomic_proto::Manifest) -> Result<(), IdentityError> {
        // Before the person has an ID there is no one to grant from; the
        // grants follow when it is made.
        let Some(owner) = self.person.peek()? else {
            return Ok(());
        };
        let resources = self.resources(&owner)?;
        let done = self.apps.granted(&self.person, &resources, manifest);
        // Whatever happened, the next check reads the grants again.
        self.held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&manifest.id);
        *self.revoked.lock().unwrap_or_else(|p| p.into_inner()) = None;
        done
    }

    /// How many resources have been recorded through the handle kept
    /// now, or `None` with none kept. A different answer after issuing
    /// grants means a resource was recorded that was not there before.
    fn recorded(&self) -> Option<u64> {
        let kept = self.resources.lock().unwrap_or_else(|p| p.into_inner());
        kept.as_ref().map(|r| r.recorded())
    }

    fn held(&self, app: &str) -> Option<Arc<Held>> {
        let mut all = self.held.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(held) = all.get(app) {
            return Some(Arc::clone(held));
        }
        let grants = self.apps.grants(app);
        let principal = self.apps.principal(app)?;
        if grants.is_empty() {
            return None;
        }
        let held = Arc::new(Held { principal, grants });
        all.insert(app.to_string(), Arc::clone(&held));
        Some(held)
    }

    /// Every revoked grant. A list that cannot be read is an error, kept
    /// for no one: it is read again on the next check.
    fn revoked(&self) -> Result<Arc<BTreeSet<id_grants::GrantId>>, IdentityError> {
        let mut kept = self.revoked.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(revoked) = kept.as_ref() {
            return Ok(Arc::clone(revoked));
        }
        let read = self.apps.revoked().map_err(revoked_unreadable)?;
        Ok(Arc::clone(kept.insert(Arc::new(read))))
    }

    /// The check for one call, without issuing anything (see `Checked`).
    fn check(&self, manifest: &isonomic_proto::Manifest, call: &isonomic_proto::Call) -> Checked {
        let Some((action, target)) = check::target(manifest, call) else {
            return Checked::Allowed;
        };
        // No ID on this computer yet (or none possible): the manifest's own
        // checks are what holds, as before the person had one.
        let owner = match self.person.peek() {
            Ok(Some(owner)) => owner,
            Ok(None) | Err(IdentityError::Unavailable(_)) => return Checked::Allowed,
            Err(e) => return Checked::Refused(unavailable(e)),
        };
        let app = manifest.id.as_str();
        let Some(held) = self.held(app) else {
            return Checked::NeedsGrants;
        };
        let resources = match self.resources(&owner) {
            Ok(r) => r,
            Err(e) => return Checked::Refused(unavailable(e)),
        };
        let found = match &target {
            check::Target::Space => resources.find(app, resources::kind::SPACE, app),
            check::Target::Schema(name) => resources.find("", resources::kind::SCHEMA, name),
            check::Target::Events => {
                resources.find(app, resources::kind::EVENTS, resources::kind::EVENTS)
            }
        };
        let Some(resource) = found else {
            return Checked::NeedsGrants;
        };
        // No grant is honoured while the revoked list cannot be read.
        let revoked = match self.revoked() {
            Ok(r) => r,
            Err(e) => return Checked::Refused(unavailable(e)),
        };
        let world = world::CapsuleWorld {
            logs: self.person.logs(),
            resources: &resources,
            revoked: &revoked,
        };
        let now = self.person.now();
        let decision = world::decide(
            &world,
            &self.chains,
            &held.principal,
            &action,
            &resource,
            &held.grants,
            now,
        );
        let verb = action.as_str();
        match decision {
            id_check::Decision::Allow(_) => Checked::Allowed,
            id_check::Decision::Ask(_) => Checked::Refused(WireError::new(
                ErrorCode::CapabilityDenied,
                format!("{app} needs the person's approval before it can {verb} this."),
            )),
            id_check::Decision::Deny(reason) => Checked::Refused(WireError::new(
                ErrorCode::CapabilityDenied,
                format!("The person's grants don't let {app} {verb} this ({reason:?})."),
            )),
        }
    }

    fn fill_in(&self) -> Result<usize, IdentityError> {
        let Some(approved) = &self.approved else {
            return Ok(0);
        };
        if self.person.peek()?.is_none() {
            return Ok(0);
        }
        self.misses.changed();
        let mut given = 0;
        let manifests = approved
            .manifests()
            .map_err(|e| IdentityError::Unavailable(e.message))?;
        for manifest in manifests {
            if self.apps.grants(&manifest.id).is_empty() {
                self.granted(&manifest)?;
                given += 1;
            }
        }
        self.misses.changed();
        Ok(given)
    }
}

/// The revoked grants list could not be read: logged, and an error that
/// lets no grant be honoured until it can be.
pub(crate) fn revoked_unreadable(e: std::io::Error) -> IdentityError {
    capsule_core::log::line(&format!(
        "identity: the revoked grants list can't be read ({e}); no grant is honoured until it can"
    ));
    IdentityError::Unreadable(format!("the revoked grants list: {e}"))
}

fn unavailable(e: impl std::fmt::Display) -> WireError {
    WireError::new(ErrorCode::IdentityUnavailable, e.to_string())
}

impl broker::Identity for IdentityService {
    fn kit_export(
        &self,
        person_asked: bool,
    ) -> BoxFuture<'_, Result<isonomic_proto::identity::RecoveryKit, WireError>> {
        Box::pin(kit_calls::export(self.clone(), person_asked))
    }

    fn kit_restore(
        &self,
        restore: isonomic_proto::identity::KitRestore,
    ) -> BoxFuture<'_, Result<isonomic_proto::identity::KitRestored, WireError>> {
        Box::pin(kit_calls::restore(self.clone(), restore))
    }

    fn kit_saved(&self) -> BoxFuture<'_, Result<(), WireError>> {
        Box::pin(kit_calls::saved(self.clone()))
    }

    fn kit_status(&self) -> BoxFuture<'_, Result<isonomic_proto::identity::KitStatus, WireError>> {
        let status = IdentityService::kit_status(self);
        Box::pin(async move {
            Ok(isonomic_proto::identity::KitStatus {
                saved_at: status.saved_at,
                exported_at: status.exported_at,
            })
        })
    }

    fn get(&self) -> BoxFuture<'_, Result<Identity, WireError>> {
        let inner = Arc::clone(&self.0);
        Box::pin(async move {
            // The key store may block on the system; keep it off the runtime.
            let made = tokio::task::spawn_blocking(move || {
                let (id, created) = inner.person.get()?;
                if created {
                    // Apps approved before the ID existed get their grants.
                    inner.fill_in()?;
                }
                Ok::<_, IdentityError>((id, created))
            })
            .await;
            match made {
                Ok(Ok((id, created))) => Ok(Identity {
                    id: id.as_str().to_string(),
                    created,
                }),
                Ok(Err(e)) => Err(unavailable(e)),
                Err(e) => Err(unavailable(format!(
                    "Isonomic couldn't make your ID ({e})."
                ))),
            }
        })
    }

    fn check<'a>(
        &'a self,
        manifest: &'a isonomic_proto::Manifest,
        call: &'a isonomic_proto::Call,
    ) -> BoxFuture<'a, Result<(), WireError>> {
        Box::pin(async move {
            let no_grant = |app: &str| {
                WireError::new(
                    ErrorCode::CapabilityDenied,
                    format!("{app} has no grant from the person for this."),
                )
            };
            // Asked before, issued all its grants, and still without one for
            // this: nothing has changed since, so the answer has not.
            let target = check::target(manifest, call).map(|(_, target)| target);
            if let Some(target) = &target {
                if self.0.misses.known(&manifest.id, target) {
                    return Err(no_grant(&manifest.id));
                }
            }
            match self.0.check(manifest, call) {
                Checked::Allowed => Ok(()),
                Checked::Refused(e) => Err(e),
                Checked::NeedsGrants => {
                    // An app approved before it had grants (a Capsule from an
                    // earlier build): issue them, then check again. The key
                    // store may block, so off the runtime.
                    let inner = Arc::clone(&self.0);
                    let (manifest, call) = (manifest.clone(), call.clone());
                    let app = manifest.id.clone();
                    let done = tokio::task::spawn_blocking(move || {
                        let before = inner.recorded();
                        let issued = match inner.granted(&manifest) {
                            Ok(()) => true,
                            // No key store now: it may be there next time.
                            Err(IdentityError::Unavailable(_)) => false,
                            Err(e) => return Checked::Refused(unavailable(e)),
                        };
                        // Issuing recorded this app's resources. If any is
                        // new, a name another app asked for and missed may
                        // be there now: its miss is checked again.
                        if inner.recorded() != before {
                            inner.misses.changed();
                        }
                        let as_of = inner.misses.version();
                        let checked = inner.check(&manifest, &call);
                        // Everything the manifest gives was issued and this
                        // is still not covered: remembered, so the next such
                        // call neither issues nor writes anything.
                        if let (true, Checked::NeedsGrants, Some(target)) =
                            (issued, &checked, target)
                        {
                            inner.misses.remember(as_of, &manifest.id, target);
                        }
                        checked
                    })
                    .await;
                    match done {
                        Ok(Checked::Allowed) => Ok(()),
                        Ok(Checked::Refused(e)) => Err(e),
                        Ok(Checked::NeedsGrants) => Err(no_grant(&app)),
                        Err(e) => Err(unavailable(format!(
                            "Isonomic couldn't check the call ({e})."
                        ))),
                    }
                }
            }
        })
    }

    fn permissions<'a>(
        &'a self,
        manifest: Option<&'a isonomic_proto::Manifest>,
        call: isonomic_proto::Call,
    ) -> BoxFuture<'a, Result<isonomic_proto::Reply, WireError>> {
        let (permissions, manifest) = (self.permissions(), manifest.cloned());
        Box::pin(async move {
            // The key store may block on the system; keep it off the runtime.
            let answered =
                tokio::task::spawn_blocking(move || permissions.answer(manifest.as_ref(), call));
            answered.await.unwrap_or_else(|e| {
                Err(unavailable(format!(
                    "Isonomic couldn't answer the call ({e})."
                )))
            })
        })
    }

    fn granted<'a>(
        &'a self,
        manifest: &'a isonomic_proto::Manifest,
    ) -> BoxFuture<'a, Result<(), WireError>> {
        let inner = Arc::clone(&self.0);
        let manifest = manifest.clone();
        Box::pin(async move {
            let permissions = self.permissions();
            // An approval: what any app was missing may be there now.
            let done = tokio::task::spawn_blocking(move || {
                // A manifest that names fewer kits ends what it dropped.
                let narrowed = permissions.approved(&manifest);
                let done = inner.granted(&manifest).map(|()| narrowed);
                inner.misses.changed();
                done
            })
            .await;
            match done {
                Ok(Ok(narrowed)) => narrowed,
                // No key store on this computer: no IDs, so no grants; the
                // manifest's own checks still hold.
                Ok(Err(IdentityError::Unavailable(_))) => Ok(()),
                Ok(Err(e)) => Err(unavailable(e)),
                Err(e) => Err(unavailable(format!(
                    "Isonomic couldn't grant the app ({e})."
                ))),
            }
        })
    }
}
