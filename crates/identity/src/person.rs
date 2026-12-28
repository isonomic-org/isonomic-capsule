// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The person's Isonomic ID: made the first time it is asked for, then
//! read from the Capsule.
//!
//! Making it takes three things from the computer's key store, each labelled
//! for the Capsule (`capsule/<capsule id>/person/…`):
//!
//! - a P-256 signing key, in the secure chip when the build may use it,
//!   else in the login keychain (an unsigned build always gets the keychain);
//! - a P-256 device rotation key, for the log's next entry;
//! - the recovery kit's 32-byte seed, from which the recovery key is
//!   derived and committed (`recovery`).
//!
//! The key log is then written to `identity/person.log` in the Capsule: one
//! entry per line, its signed envelope in hexadecimal, exactly the bytes
//! the identity library made. Each step can be repeated after a crash
//! part-way: a key or seed already kept is used again, and the log file is
//! written whole and renamed into place, so it never holds half an ID.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use capsule_core::Clock;
use id_core::log::{Commitment, Kind, Log, Op};
use id_core::{KeyAlg, PrincipalId, Signer};
use id_keys::{KeyError, KeyHandle, KeyStore, StoredKey};

use crate::directory::Logs;
use crate::recovery::{new_seed, recovery_public_key, SEED_BYTES};
use crate::secret::Seed;
use vault::Vault;

mod account_keys;
mod aside;
mod beside;
mod beside_email;
mod email;
mod email_login;
mod joined;
mod key_place;
mod restoring;
mod seed;
mod wallet;
mod wallet_account;
mod wallet_email;

pub use account_keys::AccountKeys;
pub(crate) use beside::Side;
pub use beside::SignInKey;
pub use email::EmailError;
pub use key_place::KeyPlace;
pub use wallet::LinkError;
pub use wallet_account::{Member, WalletAsk, WalletLogs, WalletLogsError};

/// The key store and secrets a person's ID is made with.
#[derive(Clone)]
pub struct Backend {
    pub keys: Arc<dyn KeyStore>,
    pub secrets: Arc<dyn Vault>,
    /// Where `keys` makes P-256 keys ([`KeyPlace`]).
    pub p256: id_keys::Protection,
}

/// Opens the backend the first time an ID is made, not at engine start, so
/// a Capsule whose ID exists never touches the key store just to show it.
pub type OpenBackend = Box<dyn Fn() -> Result<Backend, String> + Send + Sync>;

/// Why there is no ID, in words the window shows as written.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IdentityError {
    #[error("{0}")]
    Unavailable(String),
    #[error(
        "Your computer's key store didn't let Isonomic make your ID ({0}). \
         If it's locked, unlock it, then try again."
    )]
    KeyStore(String),
    /// The ID exists, but the key that signs for it is not in the key store
    /// (a scratch Capsule's in-memory keys are gone after its first run).
    #[error(
        "Your computer's key store doesn't have the key that signs for your Isonomic ID ({0}), \
         so Isonomic can't approve a new app with it. Nothing was changed."
    )]
    NoSigningKey(String),
    #[error(
        "Isonomic couldn't save your ID in its data folder ({0}). Nothing was made; try again."
    )]
    Save(String),
    #[error("Your Isonomic ID's record can't be read ({0}). Nothing was changed.")]
    Unreadable(String),
    /// A restore from a recovery kit was stopped part-way and could not be
    /// finished; this Capsule's own ID is kept, whole, in `aside`.
    #[error(
        "A restore from a recovery kit was stopped part-way, and Isonomic couldn't finish it \
         ({cause}). Your Isonomic ID is kept in {aside}; none of it was deleted. Restart \
         Isonomic to try again."
    )]
    Unfinished { cause: String, aside: String },
    /// Another app recorded this schema first; it stays that app's.
    #[error("The schema \"{0}\" belongs to another app, so this app can't have it. Nothing was changed.")]
    SchemaTaken(String),
}

pub struct Person {
    root: PathBuf,
    file: PathBuf,
    capsule_id: String,
    open: OpenBackend,
    clock: Arc<dyn Clock>,
    /// Every log the engine has accepted, the person's own included.
    logs: Arc<Logs>,
    /// The ID once known; the lock also keeps two first calls from both
    /// making one.
    known: Mutex<Option<PrincipalId>>,
    /// The key store, once opened: only to make or sign, never to show.
    backend: Mutex<Option<Backend>>,
    /// Held by a recovery kit's restore from its checks to its last write,
    /// and around each change to the kit's status: two at once take turns.
    kit: Mutex<()>,
    /// Called at each fixed point of an export or a restore (tests only).
    kit_steps: Option<KitHook>,
}

/// What [`Person::at_each_kit_step`] calls.
type KitHook = Arc<dyn Fn(crate::kit::KitStep) + Send + Sync>;

impl Person {
    /// The person of the Capsule whose root is `root` and whose marker names
    /// `capsule_id`.
    /// A restore from a recovery kit stopped part-way is finished first,
    /// before anything reads the ID ([`restoring`]). One `Person` is made
    /// per Capsule root, at engine start, so no restore runs meanwhile.
    pub fn new(root: &Path, capsule_id: &str, open: OpenBackend, clock: Arc<dyn Clock>) -> Self {
        let finished = finish_restore(root);
        let person = Self {
            root: root.to_path_buf(),
            file: root.join("identity").join("person.log"),
            capsule_id: capsule_id.to_string(),
            open,
            clock,
            logs: Arc::new(Logs::open(root)),
            known: Mutex::new(None),
            backend: Mutex::new(None),
            kit: Mutex::new(()),
            kit_steps: None,
        };
        if matches!(finished, Some(restoring::Finished::Restored(_))) {
            person.accept_restored();
        }
        person
    }

    /// A restore stopped after the restored ID was written whole keeps
    /// that ID; its log goes into the directory as the restore would have
    /// put it, before anything looks an ID up there.
    pub(crate) fn accept_restored(&self) {
        match self.read() {
            Ok(Some(log)) => {
                let _ = self.logs.accept(log.entries());
            }
            Ok(None) => {}
            Err(e) => capsule_core::log::line(&format!(
                "identity: the restored ID's log was not taken into the directory ({e}); the \
                 next read of the ID does"
            )),
        }
    }

    /// The same person, calling `hook` at each fixed point of a recovery
    /// kit's export or restore, for tests to act at.
    #[doc(hidden)]
    pub fn at_each_kit_step(
        mut self,
        hook: impl Fn(crate::kit::KitStep) + Send + Sync + 'static,
    ) -> Self {
        self.kit_steps = Some(Arc::new(hook));
        self
    }

    pub(crate) fn at(&self, step: crate::kit::KitStep) {
        if let Some(hook) = &self.kit_steps {
            hook(step);
        }
    }

    /// Whether the recovery kit's lock is held now (tests only).
    pub(crate) fn kit_busy(&self) -> bool {
        matches!(
            self.kit.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }

    /// The recovery kit's lock (`kit`).
    pub(crate) fn kit_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.kit.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The key store, opened the first time it is needed.
    pub(crate) fn backend(&self) -> Result<Backend, IdentityError> {
        let mut kept = self.backend.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(backend) = kept.as_ref() {
            return Ok(backend.clone());
        }
        let backend = (self.open)().map_err(IdentityError::Unavailable)?;
        self.note_key_place(self.generation(), backend.p256);
        *kept = Some(backend.clone());
        Ok(backend)
    }

    /// The person's ID and the key that signs for it, making the ID first
    /// if there is none. Signing is what needs the key store after an ID
    /// exists (an unsigned build's keychain may ask the person to allow it).
    pub fn signer(&self) -> Result<(PrincipalId, StoredKey), IdentityError> {
        let (id, _) = self.get()?;
        Ok((id, self.device_key()?))
    }

    /// The key that signs for the ID, which exists. Takes no lock of an ID's.
    fn device_key(&self) -> Result<StoredKey, IdentityError> {
        let handle = KeyHandle(self.label("device-signing"));
        StoredKey::open(self.backend()?.keys, handle)
            .map_err(|e| IdentityError::NoSigningKey(e.to_string()))
    }

    /// The engine's clock.
    pub(crate) fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// When now is, for what the person signs.
    pub(crate) fn now(&self) -> u64 {
        self.clock.now_unix().max(0) as u64
    }

    /// The Capsule's id, which labels its key store items.
    pub(crate) fn capsule_id(&self) -> &str {
        &self.capsule_id
    }

    /// The Capsule's root folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The person's ID if it has been made, without making it.
    pub fn peek(&self) -> Result<Option<PrincipalId>, IdentityError> {
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(id) = known.as_ref() {
            return Ok(Some(id.clone()));
        }
        let found = self.read()?.map(|log| log.id().clone());
        // While a restore's mark is in place the ID may be about to change:
        // what was read is not kept.
        if let Some(id) = found.as_ref().filter(|_| !self.marked()) {
            *known = Some(id.clone());
        }
        Ok(found)
    }

    /// The Capsule's directory of accepted logs.
    pub fn logs(&self) -> &Arc<Logs> {
        &self.logs
    }

    /// The person's ID, and whether this call made it.
    pub fn get(&self) -> Result<(PrincipalId, bool), IdentityError> {
        if let Some(id) = self
            .known
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            return Ok((id.clone(), false));
        }
        // Not known: a restore from a recovery kit may have set this ID
        // aside. Its lock is held from its checks to its last write, so
        // this read waits for it and finds the ID it restored, rather than
        // making one in its gap. The kit's lock comes before `known`, as
        // in every restore; a caller may hold the permissions' lock here,
        // so whoever holds the kit's lock never waits for that one.
        self.at(crate::kit::KitStep::ReadWaits);
        let _kit = self.kit_lock();
        // A restore's mark left now, with no restore running, is of one
        // stopped part-way: finished before the ID is read.
        self.finish_stopped()?;
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(id) = known.as_ref() {
            return Ok((id.clone(), false));
        }
        let (log, created) = match self.read()? {
            Some(log) => (log, false),
            None => {
                let log = self.make()?;
                self.write(&log)?;
                (log, true)
            }
        };
        // The person's own log is in the directory like any other. A copy
        // that parts ways with the one accepted before is kept as a fork
        // for the person to decide (`Logs::forks`); the ID itself stands.
        let _ = self.logs.accept(log.entries());
        *known = Some(log.id().clone());
        Ok((log.id().clone(), created))
    }

    /// Which set of key store items is the person's: 1 for the ID as made
    /// here, one more for each restore from a recovery kit (`identity/keys`).
    pub(crate) fn generation(&self) -> u32 {
        std::fs::read_to_string(self.keys_file())
            .ok()
            .and_then(|t| t.trim().strip_prefix("generation ")?.parse().ok())
            .unwrap_or(1)
    }

    fn keys_file(&self) -> PathBuf {
        self.root.join("identity").join("keys")
    }

    fn label(&self, what: &str) -> String {
        self.label_at(self.generation(), what)
    }

    fn label_at(&self, generation: u32, what: &str) -> String {
        match generation {
            1 => format!("capsule/{}/person/{what}", self.capsule_id),
            n => format!("capsule/{}/person/{n}/{what}", self.capsule_id),
        }
    }

    /// The recovery seed the person's ID commits to, for the kit. Read from
    /// the key store; never made here.
    pub(crate) fn recovery_seed(&self) -> Result<Seed, IdentityError> {
        self.seed_at(self.generation())?
            .ok_or_else(|| IdentityError::KeyStore(NO_SEED.into()))
    }

    /// Adopt `kept` (a recovery kit's log, already checked against `seed`)
    /// as this Capsule's person: new device keys and a new recovery seed in
    /// this Mac's key store, and one entry signed by the kit's recovery key
    /// that retires every old signing key and commits the new keys. The ID
    /// does not change. The new seed is returned: the old kit is spent.
    pub(crate) fn restore(
        &self,
        mut kept: Log,
        seed: &[u8; SEED_BYTES],
    ) -> Result<(Log, Seed), IdentityError> {
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        let backend = self.backend()?;
        // The first generation past this one whose labels are free: an
        // attempt that failed after storing its seed, or an ID set aside
        // after a restore (its seed perhaps deleted once its kit was
        // saved), holds labels the key store will not overwrite.
        let mut generation = self.generation() + 1;
        while self.generation_taken(&backend, generation)? {
            generation = generation
                .checked_add(1)
                .ok_or_else(|| IdentityError::KeyStore("no key generation is left".into()))?;
        }
        let label = |what: &str| self.label_at(generation, what);
        // The new seed is kept before anything commits to it.
        let fresh = new_seed().map_err(|_| IdentityError::KeyStore("no random bytes".into()))?;
        backend
            .secrets
            .put_once(&label("recovery-seed"), fresh.as_slice())
            .map_err(IdentityError::KeyStore)?;
        let signing = key(&backend.keys, &label("device-signing"), KeyAlg::P256)?;
        let rotation = key(&backend.keys, &label("device-rotation"), KeyAlg::P256)?;
        let mut ops: Vec<Op> = kept
            .state()
            .keys
            .keys()
            .cloned()
            .map(Op::RemoveKey)
            .collect();
        ops.push(Op::add(signing.public_key()));
        let next = vec![
            Commitment::device(&rotation.public_key()),
            Commitment::recovery(&recovery_public_key(&fresh)),
        ];
        let at = self.now().max(kept.state().at);
        kept.append(
            ops,
            next,
            at,
            &crate::recovery::RecoverySigner::new(seed),
            &crate::directory::checks(),
        )
        .map_err(|e| IdentityError::KeyStore(format!("the recovery entry was refused: {e:?}")))?;
        // The key labels first: a crash before the log is written leaves
        // the next attempt a fresh generation.
        crate::files::write_whole(
            &self.keys_file(),
            format!("generation {generation}\n").as_bytes(),
        )
        .map_err(|e| IdentityError::Save(e.to_string()))?;
        self.note_key_place(generation, backend.p256);
        self.at(crate::kit::KitStep::Labelled);
        self.write(&kept)?;
        self.at(crate::kit::KitStep::Written);
        let _ = self.logs.accept(kept.entries());
        *known = Some(kept.id().clone());
        Ok((kept, fresh))
    }

    fn make(&self) -> Result<Log, IdentityError> {
        let backend = self.backend()?;
        let seed = self.seed(backend.secrets.as_ref())?;
        let signing = key(&backend.keys, &self.label("device-signing"), KeyAlg::P256)?;
        let rotation = key(&backend.keys, &self.label("device-rotation"), KeyAlg::P256)?;
        let next = vec![
            Commitment::device(&rotation.public_key()),
            Commitment::recovery(&recovery_public_key(&seed)),
        ];
        let at = self.clock.now_unix().max(0) as u64;
        let ops = vec![Op::add(signing.public_key())];
        // A wallet is linked by a later entry (`wallet`): a log may not bind
        // one in its first.
        Log::create(Kind::Person, None, ops, next, at, &signing)
            .map_err(|e| IdentityError::KeyStore(format!("{e:?}")))
    }

    /// The recovery seed: kept before anything commits to it.
    fn seed(&self, secrets: &dyn Vault) -> Result<Seed, IdentityError> {
        let name = self.label("recovery-seed");
        if let Some(kept) = secrets.get(&name).map_err(IdentityError::KeyStore)? {
            return as_seed(kept);
        }
        let seed = new_seed().map_err(|_| IdentityError::KeyStore("no random bytes".into()))?;
        secrets
            .put_once(&name, seed.as_slice())
            .map_err(IdentityError::KeyStore)?;
        Ok(seed)
    }

    pub(crate) fn read(&self) -> Result<Option<Log>, IdentityError> {
        let unreadable = |e: crate::files::FileError| IdentityError::Unreadable(e.to_string());
        let Some(entries) = crate::files::read_log(&self.file).map_err(unreadable)? else {
            return Ok(None);
        };
        Log::open(entries, &crate::directory::checks())
            .map(Some)
            .map_err(|e| IdentityError::Unreadable(format!("{e:?}")))
    }

    fn write(&self, log: &Log) -> Result<(), IdentityError> {
        crate::files::write_log(&self.file, log.entries())
            .map_err(|e| IdentityError::Save(e.to_string()))
    }
}

/// Finish a restore stopped part-way in the Capsule at `root`, saying
/// what was done; an error is logged, and the next read of the ID, export
/// or restore tries again, refusing while it can't be finished.
fn finish_restore(root: &Path) -> Option<restoring::Finished> {
    match restoring::finish(root) {
        Ok(done) => {
            aside::log_finished(&done);
            Some(done)
        }
        Err(e) => {
            capsule_core::log::line(&format!(
                "identity: a restore stopped part-way could not be finished ({})",
                e.cause
            ));
            None
        }
    }
}

/// What is said when no recovery seed is kept for the ID here.
pub(crate) const NO_SEED: &str = "no recovery seed is kept for this ID";

/// A seed the key store kept, its bytes zeroed once copied.
fn as_seed(kept: Vec<u8>) -> Result<Seed, IdentityError> {
    let kept = zeroize::Zeroizing::new(kept);
    let mut seed: Seed = zeroize::Zeroizing::new([0u8; SEED_BYTES]);
    if kept.len() != SEED_BYTES {
        return Err(IdentityError::KeyStore(
            "the kept recovery seed is not 32 bytes".into(),
        ));
    }
    seed.copy_from_slice(&kept);
    Ok(seed)
}

/// The key under `label`, made with `alg` if it is not kept yet.
pub(crate) fn key(
    store: &Arc<dyn KeyStore>,
    label: &str,
    alg: KeyAlg,
) -> Result<StoredKey, IdentityError> {
    let failed = |e: KeyError| IdentityError::KeyStore(e.to_string());
    match StoredKey::open(Arc::clone(store), KeyHandle(label.to_string())) {
        Ok(key) => Ok(key),
        Err(KeyError::NotFound) => {
            StoredKey::generate(Arc::clone(store), alg, label).map_err(failed)
        }
        Err(e) => Err(failed(e)),
    }
}
