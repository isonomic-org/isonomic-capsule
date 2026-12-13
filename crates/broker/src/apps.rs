// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Approved apps and their capability tokens (SDK request R1).
//!
//! A token is a keyed hash of the app id and its approved capabilities,
//! with a secret kept in the Capsule directory. The same approval gives the
//! same token after a restart, so the window's open tabs keep working, and
//! nobody without the secret can forge one. The registry stores only a
//! digest of each token. Tokens never appear in logs or error messages.
//!
//! Every call an app makes names its token, so what a token resolves to is
//! kept in memory after its first lookup. Whatever is kept is dropped on
//! every approval, before its write and again after it: no call sees an
//! earlier manifest once `grant` has answered, and no call waits on the
//! write. Approvals
//! are the only writes to the grants there are; a revocation, when the
//! store gets one, must come through here the same way.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use isonomic_proto::{ErrorCode, Manifest, Token, WireError};
use registry::{Grant, GrantStore};
use sha2::{Digest, Sha256};

const KEY_BYTES: usize = 32;

/// The owner of the shell's own agent sessions.
pub const RESERVED_SHELL_ID: &str = "shell";
const TOKEN_PREFIX: &str = "tok-";

/// The engine's token secret. `Debug` never prints it.
pub struct TokenKey([u8; KEY_BYTES]);

impl std::fmt::Debug for TokenKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenKey(..)")
    }
}

impl TokenKey {
    /// A fixed key (tests).
    pub fn fixed(bytes: [u8; KEY_BYTES]) -> Self {
        Self(bytes)
    }

    /// Read the key at `path`, or create it, user-only, from the system's
    /// random source. A file of the wrong length is an error, not replaced:
    /// replacing it would silently invalidate every token.
    pub fn load_or_create(path: &Path) -> std::io::Result<Self> {
        match Self::load(path)? {
            Some(key) => Ok(key),
            None => Self::create(path),
        }
    }

    fn load(path: &Path) -> std::io::Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let key = bytes.try_into().map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("{} is not a {KEY_BYTES}-byte key", path.display()),
                    )
                })?;
                Ok(Some(Self(key)))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Write a new key beside `path`, synced, then link it into place. The
    /// key file is never seen part-written, so a crash here cannot leave a
    /// short key that stops every later start. The link fails if another
    /// engine got there first; its key is kept.
    fn create(path: &Path) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let key = crate::random::bytes::<KEY_BYTES>()?;
        // A name of its own, made new: two creates at once, in this
        // process or another, never write into the same part file.
        let mut part = path.as_os_str().to_owned();
        part.push(format!(
            ".part-{}",
            crate::random::hex(&crate::random::bytes::<8>()?)
        ));
        let part = std::path::PathBuf::from(part);
        let linked = (|| {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&part)?;
            file.write_all(&key)?;
            file.sync_all()?;
            std::fs::hard_link(&part, path)
        })();
        let _ = std::fs::remove_file(&part);
        match linked {
            // The link is a change to the folder: synced, so a power cut
            // after the first start cannot undo it and leave every token
            // issued under this key unknown.
            Ok(()) => {
                let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
                capsule_core::durable::sync_folder(folder.unwrap_or(Path::new(".")))?;
                Ok(Self(key))
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::load(path)?.ok_or(error)
            }
            Err(error) => Err(error),
        }
    }

    /// HMAC-SHA256 of `message` under this key.
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        const BLOCK: usize = 64;
        let mut padded = [0u8; BLOCK];
        padded[..KEY_BYTES].copy_from_slice(&self.0);
        let pad = |byte: u8| padded.map(|b| b ^ byte);
        let inner = Sha256::new()
            .chain_update(pad(0x36))
            .chain_update(message)
            .finalize();
        Sha256::new()
            .chain_update(pad(0x5c))
            .chain_update(inner)
            .finalize()
            .into()
    }
}

use crate::random::hex;

/// What the registry stores for a token: enough to recognise it, useless
/// for making calls.
fn digest(token: &Token) -> String {
    hex(&Sha256::digest(token.as_str().as_bytes()))
}

fn internal(what: &str, error: impl std::fmt::Display) -> WireError {
    WireError::new(ErrorCode::Internal, format!("{what}: {error}"))
}

/// What tokens were last found to resolve to, by token digest.
#[derive(Default)]
struct Resolved {
    manifests: HashMap<String, Arc<Manifest>>,
    /// Counts the approvals: a lookup that began before one does not keep
    /// what it read.
    approvals: u64,
}

/// The approved apps, persisted in the registry.
pub struct Apps {
    store: GrantStore,
    key: TokenKey,
    resolved: Mutex<Resolved>,
    /// Held by one approval at a time, from its owner check to its write.
    granting: Mutex<()>,
}

impl Apps {
    pub fn new(store: GrantStore, key: TokenKey) -> Self {
        Self {
            store,
            key,
            resolved: Mutex::new(Resolved::default()),
            granting: Mutex::new(()),
        }
    }

    /// A panic elsewhere must not turn every later call into one.
    fn resolved(&self) -> MutexGuard<'_, Resolved> {
        self.resolved.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The token this approval yields: the same for the same app id and
    /// capabilities, under the same key.
    fn token_for(&self, manifest: &Manifest) -> Token {
        let capabilities =
            serde_json::to_string(&manifest.capabilities).expect("capabilities serialize");
        // The id cannot contain a NUL, so the two parts cannot run together.
        let message = format!("{}\0{capabilities}", manifest.id);
        Token::new(format!(
            "{TOKEN_PREFIX}{}",
            hex(&self.key.mac(message.as_bytes()))
        ))
    }

    /// `apps.grant`: validate, persist, then answer with the token.
    pub fn grant(&self, manifest: &Manifest) -> Result<Token, WireError> {
        // Sessions the shell creates are owned by the app id `shell`; no app
        // may ever hold it.
        if manifest.id == RESERVED_SHELL_ID {
            let message = format!("the app id {RESERVED_SHELL_ID:?} is reserved");
            return Err(WireError::new(ErrorCode::InvalidManifest, message));
        }
        manifest
            .validate()
            .map_err(|error| WireError::new(ErrorCode::InvalidManifest, error.to_string()))?;
        let token = self.token_for(manifest);
        let grant = Grant {
            app: manifest.id.clone(),
            manifest: serde_json::to_string(manifest).map_err(|e| internal("manifest", e))?,
        };
        // Approvals one at a time: the owner check and the write go
        // together, so two approvals cannot both take one schema. Lookups
        // never wait on this lock or on the write.
        let _granting = self.granting.lock().unwrap_or_else(|p| p.into_inner());
        // A schema belongs to the first app that declared it. Every app
        // ever approved is kept, so a revoked app's schemas stay its own.
        let others = self.manifests()?;
        if let Err(error) = manifest.check_owners(&others) {
            return Err(WireError::new(
                ErrorCode::InvalidManifest,
                error.to_string(),
            ));
        }
        // What was kept is dropped before the write and again after it:
        // a lookup that read the grants during the write keeps nothing,
        // so none answers from an earlier manifest once this answers.
        // Dropped even if the write failed, whatever it left behind.
        self.forget();
        let recorded = self.store.record(&grant, &digest(&token));
        self.forget();
        recorded.map_err(|e| internal("could not record the grant", e))?;
        Ok(token)
    }

    /// Drop every kept lookup, and stop any lookup under way from keeping
    /// what it read.
    fn forget(&self) {
        let mut resolved = self.resolved();
        resolved.manifests.clear();
        resolved.approvals += 1;
    }

    /// Every approved app's manifest, for work that follows each approval
    /// (the apps' Isonomic IDs and grants). A grants store that cannot be
    /// read is logged and an error, never "no apps".
    pub fn manifests(&self) -> Result<Vec<Manifest>, WireError> {
        let grants = self.store.all().map_err(|e| {
            capsule_core::log::line(&format!("broker: the approved apps can't be read ({e})"));
            internal("could not read the grants", e)
        })?;
        Ok(grants
            .into_iter()
            .filter_map(|g| serde_json::from_str(&g.manifest).ok())
            .collect())
    }

    /// The approved manifest a token was issued for, as it stands now.
    /// A token never issued is looked up each time: only approvals are
    /// kept, so guessing tokens fills nothing.
    pub fn manifest(&self, token: &Token) -> Result<Arc<Manifest>, WireError> {
        let digest = digest(token);
        let approvals = {
            let resolved = self.resolved();
            if let Some(manifest) = resolved.manifests.get(&digest) {
                return Ok(Arc::clone(manifest));
            }
            resolved.approvals
        };
        let found = self
            .store
            .find(&digest)
            .map_err(|e| internal("could not read the grants", e))?;
        let Some(grant) = found else {
            return Err(WireError::new(
                ErrorCode::UnknownToken,
                "this token was never issued, or was revoked",
            ));
        };
        let manifest: Manifest =
            serde_json::from_str(&grant.manifest).map_err(|e| internal("stored manifest", e))?;
        let manifest = Arc::new(manifest);
        let mut resolved = self.resolved();
        // An approval since the read may have changed it: not kept.
        if resolved.approvals == approvals {
            resolved.manifests.insert(digest, Arc::clone(&manifest));
        }
        Ok(manifest)
    }
}

#[cfg(test)]
#[path = "apps_tests.rs"]
mod tests;
