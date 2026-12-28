// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where snapshots are kept: a folder, or the account's Cloud Vault. A
//! save, a list and a restore each open the place they name the same way
//! and then work on it alone, through [`Store`].

use std::sync::Arc;

use archive::{Folder, Found, Head, PackId, Refused};
use cloud_vault::Opening;
use id_backup::Root;
use isonomic_proto::backup::{Destination, Vault};
use isonomic_proto::{ErrorCode, WireError};

use crate::errors::{self, code};
use crate::openers::{kept as openers_kept, Member};
use crate::Inner;

/// A place that keeps snapshots: what a save, a list and a restore need of
/// it beyond [`archive::Destination`].
pub trait Store: archive::Destination + Send + Sync {
    /// The names of the Capsules with a snapshot here, in order.
    fn backups(&self) -> Result<Vec<String>, Refused>;
    /// Every snapshot of `capsule` here, newest first.
    fn snapshots(&self, capsule: &str) -> Result<Vec<Head>, Refused>;
    /// The small file `name` kept on the shelf `shelf` beside the
    /// snapshots ([`crate::openers`]).
    fn side(&self, shelf: &str, name: &str) -> Result<Option<Vec<u8>>, Refused>;
    /// Keep `bytes` as that file, in place of the last.
    fn put_side(&self, shelf: &str, name: &str, bytes: &[u8]) -> Result<(), Refused>;
}

impl Store for Folder {
    fn backups(&self) -> Result<Vec<String>, Refused> {
        Folder::backups(self)
    }
    fn snapshots(&self, capsule: &str) -> Result<Vec<Head>, Refused> {
        Folder::snapshots(self, capsule)
    }
    fn side(&self, shelf: &str, name: &str) -> Result<Option<Vec<u8>>, Refused> {
        Folder::side(self, shelf, name)
    }
    fn put_side(&self, shelf: &str, name: &str, bytes: &[u8]) -> Result<(), Refused> {
        Folder::put_side(self, shelf, name, bytes)
    }
}

/// The account's Cloud Vault, as this engine reaches it. It keeps the same
/// snapshots a folder does, encrypted with the same key, and never opens
/// them. Every call may block on the network.
pub trait CloudVault: Send + Sync {
    /// A way to the account's Vault now, or why there is none.
    fn open(&self, reach: &Reach<'_>) -> Result<Arc<dyn Store>, Unopened>;
    /// The plan and the bytes used, as last heard from it. Never blocks:
    /// `backup.get` and every change ask it.
    fn usage(&self) -> Option<Vault>;
}

/// What reaching the account's Vault takes of this computer: its place in
/// the account, and what it holds of the owner wallet's root.
pub struct Reach<'a> {
    pub member: &'a Member,
    /// The root's public parts, kept since the wallet was linked or signed
    /// here.
    pub opening: Option<&'a Opening>,
    /// The root itself, while the wallet signs.
    pub root: Option<&'a Root>,
}

/// Why the account's Vault can't be used now.
#[derive(Debug)]
pub enum Unopened {
    /// The network doesn't reach it, in plain words.
    Unreachable(String),
    /// Only the owner phone wallet finds the account's Vault from here:
    /// it has to sign once.
    NeedsWallet,
    /// It answered and refused, in plain words for the window.
    Refused(String),
}

/// The remote switch as a store sees it.
type Remote = Arc<dyn Fn() -> bool + Send + Sync>;

/// A store reached over the network, which stops reaching it as soon as
/// "Only this device" is turned on: a save or a fetch under way then fails
/// at its next call, before anything more is sent or read.
struct Switched {
    store: Arc<dyn Store>,
    remote: Remote,
}

impl Switched {
    fn allowed(&self) -> Result<&dyn Store, Refused> {
        match (self.remote)() {
            true => Ok(&*self.store),
            false => Err(Refused::Other(ONLY_THIS_DEVICE.into())),
        }
    }
}

const ONLY_THIS_DEVICE: &str = "Only this device was turned on, so Cloud Vault was not reached";

impl archive::Destination for Switched {
    fn has(&self, ids: &[PackId]) -> Result<Vec<bool>, Refused> {
        self.allowed()?.has(ids)
    }
    fn put_pack(&self, id: PackId, bytes: &[u8]) -> Result<(), Refused> {
        self.allowed()?.put_pack(id, bytes)
    }
    fn get_pack(&self, id: PackId) -> Result<Vec<u8>, Refused> {
        self.allowed()?.get_pack(id)
    }
    fn head(&self, capsule: &str) -> Result<Option<Found>, Refused> {
        self.allowed()?.head(capsule)
    }
    fn put_head(&self, capsule: &str, after: Option<&Head>, next: &Head) -> Result<(), Refused> {
        self.allowed()?.put_head(capsule, after, next)
    }
    fn head_numbered(&self, capsule: &str, number: u64) -> Result<Option<Head>, Refused> {
        self.allowed()?.head_numbered(capsule, number)
    }
}

impl Store for Switched {
    fn backups(&self) -> Result<Vec<String>, Refused> {
        self.allowed()?.backups()
    }
    fn snapshots(&self, capsule: &str) -> Result<Vec<Head>, Refused> {
        self.allowed()?.snapshots(capsule)
    }
    fn side(&self, shelf: &str, name: &str) -> Result<Option<Vec<u8>>, Refused> {
        self.allowed()?.side(shelf, name)
    }
    fn put_side(&self, shelf: &str, name: &str, bytes: &[u8]) -> Result<(), Refused> {
        self.allowed()?.put_side(shelf, name, bytes)
    }
}

/// A place opened, and the owner wallet's root if the wallet signed to
/// find it.
pub(crate) struct Opened {
    pub store: Arc<dyn Store>,
    pub root: Option<Arc<Root>>,
}

impl Inner {
    /// Open `place`, or say why it can't be used now, with `root` if the
    /// owner wallet just signed. Blocks on the network for Vault.
    pub(crate) fn open(
        &self,
        place: &Destination,
        root: Option<&Root>,
    ) -> Result<Arc<dyn Store>, WireError> {
        match place {
            Destination::Folder { path } => {
                let folder = Folder::new(path);
                if !folder.reachable() {
                    return Err(errors::unreachable(path));
                }
                Ok(Arc::new(folder))
            }
            Destination::Vault {} => self.open_vault(root),
            _ => Err(code(
                ErrorCode::BadRequest,
                "this engine cannot back up there",
            )),
        }
    }

    fn open_vault(&self, root: Option<&Root>) -> Result<Arc<dyn Store>, WireError> {
        if !(self.options.remote)() {
            return Err(code(
                ErrorCode::RemoteDisabled,
                "Turn off Only this device to use Cloud Vault.",
            ));
        }
        let Some(cloud) = &self.options.cloud else {
            return Err(code(
                ErrorCode::BackupUnreachable,
                "This version of Isonomic can't reach Cloud Vault yet. Choose a folder for now.",
            ));
        };
        let member = self.member()?;
        let kept = openers_kept::read(self.root());
        let opening = kept
            .opening
            .as_ref()
            .and_then(openers_kept::KeptOpening::opening);
        let reach = Reach {
            member: &member,
            opening: opening.as_ref(),
            root,
        };
        let store = cloud.open(&reach).map_err(|why| match why {
            Unopened::Unreachable(why) => code(
                ErrorCode::BackupUnreachable,
                format!("Isonomic can't reach Cloud Vault ({why}). Try again in a moment."),
            ),
            Unopened::NeedsWallet => code(
                ErrorCode::BackupNeedsWallet,
                "Sign with the phone wallet that owns your account to find your backups in Cloud \
                 Vault from this computer.",
            ),
            Unopened::Refused(why) => code(ErrorCode::BackupRefused, why),
        })?;
        let remote = Arc::clone(&self.options.remote);
        Ok(Arc::new(Switched { store, remote }))
    }

    /// [`Inner::open`] off the runtime. Where only the owner wallet finds
    /// the account's Vault from here and `ask` is set, the wallet is asked
    /// to sign once, and the root it brings comes back with the place.
    pub(crate) async fn open_off(
        self: &Arc<Self>,
        place: &Destination,
        ask: bool,
    ) -> Result<Opened, WireError> {
        let opened = self.open_blocking(place, None).await;
        match opened {
            Err(e) if ask && e.code == ErrorCode::BackupNeedsWallet => {
                let Some(root) = crate::opening::root_from_wallet(self).await? else {
                    return Err(e);
                };
                let store = self.open_blocking(place, Some(Arc::clone(&root))).await?;
                Ok(Opened {
                    store,
                    root: Some(root),
                })
            }
            other => other.map(|store| Opened { store, root: None }),
        }
    }

    async fn open_blocking(
        self: &Arc<Self>,
        place: &Destination,
        root: Option<Arc<Root>>,
    ) -> Result<Arc<dyn Store>, WireError> {
        let (inner, place) = (Arc::clone(self), place.clone());
        tokio::task::spawn_blocking(move || {
            let store = inner.open(&place, root.as_deref())?;
            // The root's public parts open the account's Vault from here on.
            if let Some(root) = root {
                inner.keep_opening(Opening::of(&root))?;
            }
            Ok(store)
        })
        .await
        .map_err(|e| code(ErrorCode::Internal, e.to_string()))?
    }

    /// What the account's Vault said last, while it is the destination.
    pub(crate) fn vault_usage(&self, destination: Option<&Destination>) -> Option<Vault> {
        match destination {
            Some(Destination::Vault {}) => self.options.cloud.as_ref()?.usage(),
            _ => None,
        }
    }
}
