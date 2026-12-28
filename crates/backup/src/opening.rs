// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The calls that decide who opens a Capsule's backup, and the opening of
//! a backup's key at a restore ([`crate::openers`] has the formats).
//!
//! - At each save, the list of wraps there is written again ([`after_save`]).
//! - `backup.wallet_link` has the owner phone wallet sign twice, records
//!   its root and writes the list.
//! - `backup.approve` lets a computer of the account in, after the
//!   person confirms here.
//! - A restore opens the key with this computer's own wrap, else answers
//!   who else can open it, else with `wallet: true` has the phone wallet
//!   sign once ([`open_key`]).

use std::sync::Arc;

use archive::{ArchiveKey, Head};
use id_backup::wraps::{RootRecord, Wraps};
use id_backup::Root;
use isonomic_proto::backup::{Approve, Backup as State, WalletSigning};
use isonomic_proto::{ErrorCode, WireError};

use crate::errors::code;
use crate::openers::list::At;
use crate::openers::{card, kept, list, wallet, Account, Member, Owner, Signed};
use crate::place::Store;
use crate::{key, Inner};

/// What a call that decides who opens the backup has to work with.
struct Opening {
    account: Arc<dyn Account>,
    member: Member,
    owner: Option<Owner>,
}

fn internal(e: impl std::fmt::Display) -> WireError {
    code(ErrorCode::Internal, e.to_string())
}

fn refused(why: &str) -> WireError {
    code(ErrorCode::AccountRefused, why)
}

impl Inner {
    fn opening(&self) -> Result<Opening, WireError> {
        let account = self.opening_account()?;
        let member = account.member().map_err(internal)?;
        let owner = account.owner().map_err(internal)?;
        Ok(Opening {
            account,
            member,
            owner,
        })
    }

    /// Keep who opens the backup, as `list` says, and tell everyone.
    fn show(&self, opening: &Opening, list: Option<&Wraps>) {
        let shown = list::shown(&opening.member, list, opening.owner.as_ref());
        let mut kept = kept::read(self.root());
        if kept.shown.as_ref() != Some(&shown) {
            kept.shown = Some(shown.clone());
            if let Err(e) = kept::write(self.root(), &kept) {
                capsule_core::log::line(&format!(
                    "backup: who can open the backups was not kept ({e})"
                ));
            }
        }
        *self.shown.lock().unwrap_or_else(|p| p.into_inner()) = Some(shown);
        self.changed();
    }

    /// Write the list for `key` at `store` now, with `root` if one was just
    /// recorded, and show it. With [`Inner::changing_openers`] held.
    fn rewrite(
        &self,
        store: &dyn Store,
        opening: &Opening,
        key: &ArchiveKey,
        root: Option<RootRecord>,
    ) -> Result<(), WireError> {
        let own = card::own(&self.options.vault, &opening.member.this_key()).map_err(internal)?;
        let backup = self.backup();
        let at = At {
            store,
            backup: &backup,
            member: &opening.member,
        };
        at.publish(&own)?;
        let kept = kept::read(self.root());
        let root = root.or(kept.root);
        let mut tries = 0;
        let written = loop {
            tries += 1;
            let current = at.read()?;
            match at.write(key, current.as_ref(), (&kept.approved, root.clone()), &own) {
                Err(e) if e.code == ErrorCode::BackupConflict && tries < list::WRITE_TRIES => {}
                written => break written?,
            }
        };
        self.show(opening, Some(&written));
        Ok(())
    }

    /// Who opens the backup when nothing was read yet: this computer.
    /// Blocks on the key store.
    pub(crate) fn look_at_openers(&self) {
        let Ok(opening) = self.opening() else {
            return;
        };
        let _changing = self.changing_openers();
        if self
            .shown
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
        {
            return;
        }
        self.show(&opening, None);
    }
}

/// After a save to `store` with `key`: the list there written again. A
/// save still counts without it; the log says why.
pub(crate) fn after_save(inner: &Inner, store: &dyn Store, key: &ArchiveKey) {
    let written = inner.opening().and_then(|opening| {
        let _changing = inner.changing_openers();
        inner.rewrite(store, &opening, key, None)
    });
    if let Err(e) = written {
        capsule_core::log::line(&format!(
            "backup: who can open the backups was not written beside them ({})",
            e.message
        ));
    }
}

/// The key of `backup` at `store`, for the snapshot `head`: this Capsule's
/// own, or the one its list seals to this computer. With none, who else
/// can open it, as the error; this computer's card is left there, where it
/// may write, so an approving computer can seal to it.
pub(crate) fn open_key(
    inner: &Inner,
    store: &dyn Store,
    backup: &str,
    head: &Head,
) -> Result<ArchiveKey, Closed> {
    // A key kept here that is damaged is as none: another way may open it.
    let own_key = key::kept(&inner.options.vault, backup).unwrap_or_else(|e| {
        capsule_core::log::line(&format!("backup: {e}; trying who else opens it"));
        None
    });
    if let Some(own) = own_key.filter(|k| k.epoch() == head.epoch) {
        return Ok(own);
    }
    let opening = inner.opening().map_err(Closed::Error)?;
    let at = At {
        store,
        backup,
        member: &opening.member,
    };
    let own = card::own(&inner.options.vault, &opening.member.this_key())
        .map_err(|e| Closed::Error(internal(e)))?;
    let Some(found) = at.read().map_err(Closed::Error)? else {
        return Err(Closed::Error(isonomic_proto::backup::open::closed(
            None, None,
        )));
    };
    if let Some(key) = list::open(&found, &opening.member, &own) {
        return Ok(key);
    }
    // Left for an approving computer; a place this computer may only read
    // keeps none, and the wallet still opens it.
    if let Err(e) = at.publish(&own) {
        capsule_core::log::line(&format!(
            "backup: this computer's card was not left beside the backup ({})",
            e.message
        ));
    }
    Err(Closed::Sealed {
        approver: list::approver(&found, &opening.member),
        owner: found.root.as_ref().and(opening.owner),
        rooted: found.root.is_some(),
        list: Box::new(found),
    })
}

/// Why a backup's key did not open here.
pub(crate) enum Closed {
    /// It is not sealed to this computer: who else can open it.
    Sealed {
        approver: Option<String>,
        /// The owner wallet, when the backup is sealed to it and this
        /// computer knows it.
        owner: Option<Owner>,
        /// The backup is sealed to a wallet's root.
        rooted: bool,
        list: Box<Wraps>,
    },
    Error(WireError),
}

impl Closed {
    /// The error a restore answers, without the wallet.
    pub(crate) fn error(&self) -> WireError {
        match self {
            Closed::Error(e) => e.clone(),
            Closed::Sealed {
                approver,
                owner,
                rooted,
                ..
            } => {
                let shown = owner.as_ref().map(wallet::shown);
                let mut error =
                    isonomic_proto::backup::open::closed(approver.as_deref(), shown.as_deref());
                // Sealed to a wallet this computer does not know: it signs
                // in with it first.
                if *rooted && owner.is_none() && approver.is_none() {
                    error = code(
                        ErrorCode::BackupNeedsWallet,
                        "Sign in on this computer with the phone wallet that owns your account, \
                         then open this backup with it.",
                    );
                }
                error
            }
        }
    }
}

/// The key of a backup `closed` to this computer: by the root the owner
/// wallet just brought, if it did, else, with `ask_wallet`, by asking it
/// to sign.
pub(crate) async fn open_closed(
    inner: &Arc<Inner>,
    closed: Closed,
    root: Option<&Root>,
    ask_wallet: bool,
) -> Result<ArchiveKey, WireError> {
    match (closed, root) {
        (
            Closed::Sealed {
                rooted: true, list, ..
            },
            Some(root),
        ) => list::open_by_root(&list, root).ok_or_else(wallet::mismatch),
        (
            Closed::Sealed {
                owner: Some(owner),
                list,
                ..
            },
            None,
        ) if ask_wallet => open_with_wallet(inner, owner, *list).await,
        (closed, _) => Err(closed.error()),
    }
}

/// The key `list` seals to the owner wallet, once it signed here.
async fn open_with_wallet(
    inner: &Arc<Inner>,
    owner: Owner,
    list: Wraps,
) -> Result<ArchiveKey, WireError> {
    let message = wallet::key_of(&owner).message();
    let signed = ask_phone(inner, message, 1).await?;
    let root = wallet::opened(&owner, &signed.signatures)?;
    list::open_by_root(&list, &root).ok_or_else(wallet::mismatch)
}

/// The owner wallet's root, once it signed here: None when the account has
/// no owner wallet.
pub(crate) async fn root_from_wallet(inner: &Arc<Inner>) -> Result<Option<Arc<Root>>, WireError> {
    let Some(owner) = off(inner, |inner| inner.opening()).await?.owner else {
        return Ok(None);
    };
    // Twice, as for a link: a root that finds or opens the account must be
    // the one the wallet gives each time.
    let signed = ask_phone(inner, wallet::key_of(&owner).message(), 2).await?;
    wallet::linked(&owner, &signed.signatures).map(|root| Some(Arc::new(root)))
}

/// `backup.wallet_link`: the owner phone wallet signs twice, its root is
/// recorded, and the list at the destination is written again.
pub(crate) async fn wallet_link(inner: &Arc<Inner>) -> Result<State, WireError> {
    let opening = off(inner, |inner| inner.opening()).await?;
    if !opening.member.established(&opening.member.this_key()) {
        return Err(refused(
            "Only the computer that made your account can connect a wallet to your backups for \
             now.",
        ));
    }
    let owner = opening.owner.ok_or_else(|| {
        code(
            ErrorCode::BackupWalletUnsupported,
            "Your account has no phone wallet. Connect one to your account first.",
        )
    })?;
    let message = wallet::key_of(&owner).message();
    let signed = ask_phone(inner, message, 2).await?;
    let root = wallet::linked(&owner, &signed.signatures)?;
    let vault_opening = cloud_vault::Opening::of(&root);
    let record = RootRecord::new(
        &inner.backup(),
        wallet::NUMBER,
        &root,
        &*opening.member.this,
    )
    .map_err(internal)?;
    off(inner, move |inner| {
        let _changing = inner.changing_openers();
        let mut kept = kept::read(inner.root());
        kept.root = Some(record.clone());
        kept.opening = Some(vault_opening.into());
        kept::write(inner.root(), &kept).map_err(internal)?;
        inner.rewrite_at_destination(&opening, Some(record))
    })
    .await?;
    Ok(inner.state())
}

/// `backup.approve`: the computer `device` of the account may open this
/// computer's backups, once the person confirms here.
pub(crate) async fn approve(inner: &Arc<Inner>, approve: Approve) -> Result<State, WireError> {
    let opening = off(inner, |inner| inner.opening()).await?;
    let this = opening.member.this_key();
    let Some(computer) = opening.member.by_id(&approve.device).cloned() else {
        return Err(code(
            ErrorCode::NotFound,
            "That computer is not in your account.",
        ));
    };
    if computer.key == this {
        return Err(code(
            ErrorCode::BadRequest,
            "This computer opens its own backups.",
        ));
    }
    if !opening.member.established(&this) {
        return Err(refused(
            "Only the computer that made your account can let another one open your backups for \
             now.",
        ));
    }
    let reason = format!("let {} open your backups", computer.name);
    opening.account.confirm(reason).await?;
    off(inner, move |inner| {
        let _changing = inner.changing_openers();
        let mut kept = kept::read(inner.root());
        kept.approved.insert(approve.device.clone());
        kept::write(inner.root(), &kept).map_err(internal)?;
        inner.rewrite_at_destination(&opening, None)
    })
    .await?;
    Ok(inner.state())
}

impl Inner {
    /// Write the list at the destination again, if there is one and a key
    /// to seal. Blocks on the network for Vault.
    fn rewrite_at_destination(
        &self,
        opening: &Opening,
        root: Option<RootRecord>,
    ) -> Result<(), WireError> {
        let destination = self
            .kept
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .destination
            .clone();
        let key = key::kept(&self.options.vault, &self.backup()).map_err(internal)?;
        let (Some(destination), Some(key)) = (destination, key) else {
            // Written at the first save.
            return Ok(());
        };
        let store = self.open(&destination, None)?;
        self.rewrite(&*store, opening, &key, root)
    }
}

/// `work` on a blocking thread.
async fn off<T: Send + 'static>(
    inner: &Arc<Inner>,
    work: impl FnOnce(&Inner) -> Result<T, WireError> + Send + 'static,
) -> Result<T, WireError> {
    let inner = Arc::clone(inner);
    tokio::task::spawn_blocking(move || work(&inner))
        .await
        .map_err(internal)?
}

/// The phone wallet asked to sign `message` `times` times, shown as the
/// backup's `signing` meanwhile. One at a time.
async fn ask_phone(inner: &Arc<Inner>, message: Vec<u8>, times: u8) -> Result<Signed, WireError> {
    let _turn = inner.phone.try_lock().map_err(|_| {
        code(
            ErrorCode::BackupRunning,
            "Your phone wallet is already being asked. Finish or cancel that first.",
        )
    })?;
    let account = inner.opening_account()?;
    let phone = account.sign(message, times).await?;
    // Not shown any more once this ends, however it ends.
    let _shown = Signing(Arc::clone(inner));
    let pairing = phone.pairing.clone();
    let mut steps = phone.steps;
    let follow = {
        let inner = Arc::clone(inner);
        async move {
            loop {
                let (step, signature) = steps.borrow_and_update().clone();
                inner.set_signing(Some(WalletSigning {
                    pairing: pairing.clone(),
                    step,
                    signature,
                }));
                if steps.changed().await.is_err() {
                    break;
                }
            }
        }
    };
    // Once its steps end, the phone's answer is all that is left.
    let mut answer = phone.answer;
    let answer = tokio::select! {
        biased;
        answer = &mut answer => answer,
        () = follow => answer.await,
    };
    answer
}

/// The phone's request, shown in `backup.get` until dropped.
struct Signing(Arc<Inner>);

impl Drop for Signing {
    fn drop(&mut self) {
        self.0.set_signing(None);
    }
}

impl Inner {
    /// This computer's place in its account.
    pub(crate) fn member(&self) -> Result<Member, WireError> {
        self.opening_account()?.member().map_err(internal)
    }

    /// Keep the public parts of the owner wallet's root, which open the
    /// account's Cloud Vault from here on.
    pub(crate) fn keep_opening(&self, opening: cloud_vault::Opening) -> Result<(), WireError> {
        let _changing = self.changing_openers();
        let mut kept = kept::read(self.root());
        let opening = Some(opening.into());
        if kept.opening != opening {
            kept.opening = opening;
            kept::write(self.root(), &kept).map_err(internal)?;
        }
        Ok(())
    }

    fn opening_account(&self) -> Result<Arc<dyn Account>, WireError> {
        self.options.account.clone().ok_or_else(|| {
            code(
                ErrorCode::UnknownMethod,
                "this engine keeps no account to open backups with",
            )
        })
    }

    /// Who opens the backup, changed by this caller alone until dropped.
    pub(crate) fn changing_openers(&self) -> std::sync::MutexGuard<'_, ()> {
        self.openers.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_signing(&self, signing: Option<WalletSigning>) {
        *self.signing.lock().unwrap_or_else(|p| p.into_inner()) = signing;
        self.changed();
    }
}
