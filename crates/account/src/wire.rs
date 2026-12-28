// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `account.*` calls the engine serves: reading the account and its
//! sign-in methods, signing in with an email code or a wallet (on the page,
//! the built-in one, or a phone's by QR code, `pairing`), a wallet
//! account's email (adding, changing, removing it), and signing out.
//! The rest answer `unknown_method`, as an engine without them does; so do
//! the calls of a way to sign in that this engine has not.

use std::sync::{Arc, Weak};
use std::time::Duration;

use broker::account::not_served;
use broker::agents::BoxFuture;
use isonomic_proto::account::{
    check, needs_network, Account as Shown, AccountChange, AccountKind, Anchor, ChangeKind, Device,
    DeviceKind, Passkey, SignInMethod, SignInMethods, SignInPage, SignedIn,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use tokio::sync::broadcast;

mod joins;
mod pairing;

pub use pairing::WireSigning;

use crate::keeper::Keeper;
use crate::service::Connect;
use crate::{AccountError, Accounts, Emails, Ended, Way};

/// The name a computer of the account is shown by: nothing keeps the
/// names people give them yet, so each is told apart by its place,
/// counted from 1, oldest first.
pub fn computer_name(this: bool, number: usize) -> String {
    match this {
        true => "This computer".to_string(),
        false => format!("Computer {number}"),
    }
}

/// The account service as the broker asks it.
pub struct Wire(Arc<Inner>);

struct Inner {
    accounts: Arc<Accounts>,
    emails: Option<Emails>,
    /// False while "Only this device" is on.
    network: Box<dyn Fn() -> bool + Send + Sync>,
    changes: broadcast::Sender<AccountChange>,
}

impl Wire {
    /// Serve `accounts`, signing in through `service`, if there is one.
    /// `network` says whether the network may be used now.
    pub fn new(
        accounts: Arc<Accounts>,
        service: Option<Connect>,
        network: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        let emails = service.map(|connect| Emails::new(Arc::clone(&accounts), connect));
        let inner = Arc::new(Inner {
            accounts,
            emails,
            network: Box::new(network),
            changes: broadcast::Sender::new(16),
        });
        let (tell, asked) = (Arc::downgrade(&inner), Arc::downgrade(&inner));
        let tell = move || {
            if let Some(inner) = tell.upgrade() {
                match inner.shown() {
                    Ok(account) => inner.tell(ChangeKind::SignedIn, account),
                    Err(e) => capsule_core::log::line(&format!(
                        "account: signed in, but the window was not told ({})",
                        e.message
                    )),
                }
            }
        };
        let network = move || asked.upgrade().is_some_and(|inner| (inner.network)());
        inner.accounts.serve_window(tell, network);
        Self(inner)
    }
}

impl Wire {
    /// Look for computers that joined the account since the last look, and
    /// tell the window of each (`device_joined`). Gives how many were told.
    /// Nothing while "Only this device" is on, or for a local ID (`joins`).
    pub async fn catch_up(&self) -> usize {
        let inner = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || inner.catch_up())
            .await
            .unwrap_or_default()
    }

    /// Look [`Wire::catch_up`] every `every`, the first time after `first`,
    /// for as long as this service lasts. Needs a Tokio runtime; without
    /// one nothing is started.
    pub fn watch_joins(&self, first: Duration, every: Duration) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let inner: Weak<Inner> = Arc::downgrade(&self.0);
        runtime.spawn(async move {
            tokio::time::sleep(first).await;
            loop {
                let Some(alive) = inner.upgrade() else {
                    return;
                };
                let _ = tokio::task::spawn_blocking(move || alive.catch_up()).await;
                tokio::time::sleep(every).await;
            }
        });
    }
}

fn unavailable(e: impl std::fmt::Display) -> WireError {
    WireError::new(ErrorCode::IdentityUnavailable, e.to_string())
}

impl Inner {
    /// The account now. Makes the person's ID if there is none.
    fn shown(&self) -> Result<Shown, WireError> {
        let accounts = &self.accounts;
        let id = accounts.identity.person_id().map_err(unavailable)?;
        let made = accounts.identity.made_at().map_err(unavailable)?;
        let (address, kind) = match accounts.account().map_err(unavailable)? {
            None => (id, AccountKind::Local),
            Some(account) => (account.address, kind(account.way)),
        };
        Ok(self.account(address, kind, made))
    }

    fn account(&self, address: String, kind: AccountKind, made: Option<u64>) -> Shown {
        let anchor = match (self.network)() {
            true => Anchor::NotAnchored,
            false => Anchor::Paused,
        };
        Shown {
            address,
            kind,
            deployed: false,
            anchor,
            created: made.unwrap_or_default(),
        }
    }

    /// The account just signed in to, at `address`, as the window is
    /// shown it. Nothing here fails: the sign-in has not.
    fn signed_in_as(&self, address: String, kind: AccountKind) -> Shown {
        let made = self.accounts.identity.made_at().ok().flatten();
        self.account(address, kind, made)
    }

    fn methods(&self) -> Result<SignInMethods, WireError> {
        let account = self.accounts.account().map_err(unavailable)?;
        Ok(
            account.map_or_else(SignInMethods::default, |account| SignInMethods {
                managed: account.keeper() == Keeper::Service,
                email: account.email,
                wallet: account.wallet,
                strict: false,
            }),
        )
    }

    /// The computers in the account, this one first. Nothing keeps the names
    /// people give them yet, so each is told apart by its place.
    fn computers(&self) -> Result<Vec<Device>, WireError> {
        let found = self.accounts.computers().map_err(unavailable)?;
        // Only this computer's own keys are known to be where it says.
        let here = self.accounts.key_place().and_then(key_store);
        let numbered = found.into_iter().zip(1..);
        let mut shown: Vec<Device> = numbered
            .map(|((fingerprint, added, this), number)| Device {
                id: fingerprint.clone(),
                name: computer_name(this, number),
                kind: DeviceKind::Other,
                added,
                fingerprint,
                key_store: here.filter(|_| this),
                this,
                pending: false,
            })
            .collect();
        shown.sort_by_key(|device| !device.this);
        Ok(shown)
    }

    fn answer(&self, call: Call) -> Result<Reply, WireError> {
        match &call {
            Call::AccountGet(_) => return self.shown().map(Reply::Account),
            Call::AccountMethods(_) => return self.methods().map(Reply::SignInMethods),
            Call::AccountDevices(_) => return self.computers().map(Reply::Devices),
            // Nothing makes a passkey yet.
            Call::AccountPasskey(_) => {
                let (set_up, added) = (false, None);
                return Ok(Reply::Passkey(Passkey { set_up, added }));
            }
            Call::AccountSignOut(out) => return self.sign_out(out.keep_data),
            Call::AccountWalletCreate(create) => {
                let kept = self.accounts.wallet_create(create, self.emails.as_ref())?;
                return Ok(self.signed_in(kept.address, kind(kept.way)));
            }
            _ => {}
        }
        let Some(emails) = &self.emails else {
            return Err(not_served(&call));
        };
        match call {
            Call::AccountEmailBegin(begin) => emails.begin(&begin.email).map(Reply::Challenge),
            Call::AccountEmailVerify(verify) => emails
                .verify(&verify.challenge, verify.code.reveal())
                .map(Reply::EmailVerified),
            Call::AccountEmailCreate(finish) => {
                let kept = emails.create(&finish.challenge, Way::Email)?;
                Ok(self.signed_in(kept.address, AccountKind::Email))
            }
            Call::AccountEmailJoin(finish) => {
                let kept = emails.join(&finish.challenge)?;
                Ok(self.signed_in(kept.address, AccountKind::Email))
            }
            Call::AccountEmailAddBegin(begin) => {
                emails.add_begin(&begin.email).map(Reply::Challenge)
            }
            Call::AccountEmailAddFinish(add) => {
                emails.add_finish(&add.challenge, add.code.reveal())?;
                self.method_changed()
            }
            Call::AccountEmailChangeBegin(begin) => {
                emails.change_begin(&begin.email).map(Reply::Challenge)
            }
            Call::AccountEmailChangeFinish(change) => {
                let codes = (change.code.reveal(), change.old_code.reveal());
                emails.change_finish(&change.challenge, codes.0, codes.1)?;
                self.method_changed()
            }
            Call::AccountEmailRemove(_) => {
                emails.remove()?;
                self.method_changed()
            }
            other => Err(not_served(&other)),
        }
    }

    /// A sign-in method changed: tell the window, then answer the methods.
    fn method_changed(&self) -> Result<Reply, WireError> {
        let methods = self.methods()?;
        if let Ok(account) = self.shown() {
            self.tell(ChangeKind::MethodChanged, account);
        }
        Ok(Reply::SignInMethods(methods))
    }

    /// A sign-in was kept: tell the window, then answer. Nothing here can
    /// fail, since the sign-in has not.
    fn signed_in(&self, address: String, kind: AccountKind) -> Reply {
        let account = self.signed_in_as(address, kind);
        self.tell(ChangeKind::SignedIn, account.clone());
        Reply::Account(account)
    }

    fn tell(&self, what: ChangeKind, account: Shown) {
        let _ = self.changes.send(AccountChange {
            what,
            device: None,
            account,
        });
    }

    fn sign_out(&self, keep_data: bool) -> Result<Reply, WireError> {
        let refused = |why: &str| Err(WireError::new(ErrorCode::AccountRefused, why));
        if self.accounts.account().map_err(unavailable)?.is_none() {
            return refused("You aren't signed in on this computer.");
        }
        if !keep_data {
            return refused(
                "This version can't delete your data here when you sign out yet. Sign out and \
                 keep it. Nothing was changed.",
            );
        }
        self.accounts.sign_out().map_err(unavailable)?;
        if let Some(emails) = &self.emails {
            emails.clear();
        }
        let account = self.shown()?;
        self.tell(ChangeKind::SignedOut, account.clone());
        Ok(Reply::Account(account))
    }

    /// Give the page to sign in on with a wallet.
    async fn begin(&self, method: SignInMethod) -> Result<Reply, WireError> {
        if method != SignInMethod::Wallet {
            return Err(WireError::new(
                ErrorCode::BadRequest,
                "the page is for wallets: an email code is typed in the app",
            ));
        }
        let page = self.accounts.begin().await.map_err(|e| match e {
            AccountError::Identity(e) => unavailable(e),
            e => WireError::new(ErrorCode::AccountRefused, e.to_string()),
        })?;
        Ok(Reply::SignInPage(SignInPage {
            session: page.session,
            url: page.url,
            code: page.code,
            expires_at: page.expires_at,
        }))
    }

    /// Wait until the person ends the sign-in on the page.
    async fn finish(&self, session: &str) -> Result<Reply, WireError> {
        let ended = self.accounts.finished(session).await;
        let kept = ended.map_err(|ended| match ended {
            Ended::Declined => WireError::new(
                ErrorCode::SignInDeclined,
                "The sign-in was stopped. Nothing was changed.",
            ),
            Ended::Expired => WireError::new(
                ErrorCode::CodeExpired,
                "That sign-in page can't be used any more. Start again.",
            ),
            Ended::RemoteOff => {
                WireError::new(ErrorCode::RemoteDisabled, crate::waiting::REMOTE_OFF)
            }
            Ended::Refused(why) => WireError::new(ErrorCode::AccountRefused, why),
        })?;
        Ok(Reply::SignedIn(SignedIn {
            account: self.signed_in_as(kept.address, AccountKind::Wallet),
            method: SignInMethod::Wallet,
            wallet: kept.wallet.unwrap_or_default(),
            email: None,
        }))
    }

    fn served(&self, call: &Call) -> bool {
        match call {
            Call::AccountGet(_)
            | Call::AccountMethods(_)
            | Call::AccountDevices(_)
            | Call::AccountPasskey(_)
            | Call::AccountWalletCreate(_)
            | Call::AccountWalletPairBegin(_)
            | Call::AccountWalletPairStatus(_)
            | Call::AccountWalletPairCancel(_) => true,
            Call::AccountEmailBegin(_)
            | Call::AccountEmailVerify(_)
            | Call::AccountEmailCreate(_)
            | Call::AccountEmailJoin(_)
            | Call::AccountEmailAddBegin(_)
            | Call::AccountEmailAddFinish(_)
            | Call::AccountEmailChangeBegin(_)
            | Call::AccountEmailChangeFinish(_)
            | Call::AccountEmailRemove(_) => self.emails.is_some(),
            Call::AccountSignInBegin(_)
            | Call::AccountSignInFinish(_)
            | Call::AccountSignInCancel(_) => self.accounts.has_page(),
            // Every way to sign in, the built-in wallet's included.
            Call::AccountSignOut(_) => true,
            _ => false,
        }
    }
}

impl broker::Account for Wire {
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, WireError>> {
        let inner = Arc::clone(&self.0);
        Box::pin(async move {
            check(&call)?;
            if !inner.served(&call) {
                return Err(not_served(&call));
            }
            if needs_network(&call) && !(inner.network)() {
                return Err(WireError::new(
                    ErrorCode::RemoteDisabled,
                    crate::waiting::REMOTE_OFF,
                ));
            }
            match &call {
                Call::AccountSignInBegin(begin) => return inner.begin(begin.method).await,
                Call::AccountSignInFinish(page) => return inner.finish(&page.session).await,
                Call::AccountSignInCancel(page) => {
                    inner.accounts.cancel_page(&page.session);
                    return Ok(Reply::Done {});
                }
                Call::AccountWalletPairBegin(begin) => {
                    return inner.pair_begin(begin.purpose).await
                }
                Call::AccountWalletPairStatus(status) => {
                    return inner.pair_status(&status.session, status.after).await
                }
                Call::AccountWalletPairCancel(pairing) => {
                    inner.accounts.phone_cancel(&pairing.session);
                    return Ok(Reply::Done {});
                }
                _ => {}
            }
            // The key store and the service may block: off the runtime. A
            // sign-in finishes even if the window stops waiting for it.
            tokio::task::spawn_blocking(move || inner.answer(call))
                .await
                .unwrap_or_else(|_| Err(unavailable(crate::STOPPED)))
        })
    }

    fn changes(&self) -> Option<broadcast::Receiver<AccountChange>> {
        Some(self.0.changes.subscribe())
    }
}

/// The kind of account a sign-in by `way` makes.
fn kind(way: Way) -> AccountKind {
    match way {
        Way::Email => AccountKind::Email,
        Way::Wallet => AccountKind::Wallet,
        Way::IsonomicWallet => AccountKind::IsonomicWallet,
    }
}

/// The wire's name for where this computer's keys are. Keys in memory
/// (tests, a scratch Capsule) are in neither, so none is said.
pub fn key_store(place: identity::KeyPlace) -> Option<isonomic_proto::account::KeyStore> {
    use isonomic_proto::account::KeyStore;
    match place {
        identity::KeyPlace::SecureEnclave => Some(KeyStore::SecureChip),
        identity::KeyPlace::Keychain => Some(KeyStore::System),
        identity::KeyPlace::Memory => None,
    }
}
