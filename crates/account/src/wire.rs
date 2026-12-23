// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `account.*` calls the engine serves: reading the account and its
//! sign-in methods, and signing in with an email code. The rest answer
//! `unknown_method`, as an engine without them does; so do the email calls
//! while the engine has no sign-in service.

use std::sync::Arc;

use broker::account::not_served;
use broker::agents::BoxFuture;
use isonomic_proto::account::{
    check, needs_network, Account as Shown, AccountChange, AccountKind, Anchor, ChangeKind,
    SignInMethods,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use tokio::sync::broadcast;

use crate::service::Connect;
use crate::{Accounts, Emails, Way};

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
        Self(Arc::new(Inner {
            accounts,
            emails,
            network: Box::new(network),
            changes: broadcast::Sender::new(16),
        }))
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
            Some(account) if account.way == Way::Email => (account.address, AccountKind::Email),
            Some(account) => (account.address, AccountKind::Wallet),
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

    fn methods(&self) -> Result<SignInMethods, WireError> {
        let account = self.accounts.account().map_err(unavailable)?;
        Ok(
            account.map_or_else(SignInMethods::default, |account| SignInMethods {
                managed: account.wallet.is_none(),
                email: account.email,
                wallet: account.wallet,
                strict: false,
            }),
        )
    }

    fn answer(&self, call: Call) -> Result<Reply, WireError> {
        match &call {
            Call::AccountGet(_) => return self.shown().map(Reply::Account),
            Call::AccountMethods(_) => return self.methods().map(Reply::SignInMethods),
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
                let kept = emails.create(&finish.challenge)?;
                Ok(self.signed_in(kept.address))
            }
            Call::AccountEmailJoin(finish) => {
                let kept = emails.join(&finish.challenge)?;
                Ok(self.signed_in(kept.address))
            }
            other => Err(not_served(&other)),
        }
    }

    /// A sign-in was kept: tell the window, then answer. Nothing here can
    /// fail, since the sign-in has not.
    fn signed_in(&self, address: String) -> Reply {
        let made = self.accounts.identity.made_at().ok().flatten();
        let account = self.account(address, AccountKind::Email, made);
        let _ = self.changes.send(AccountChange {
            what: ChangeKind::SignedIn,
            device: None,
            account: account.clone(),
        });
        Reply::Account(account)
    }

    fn served(&self, call: &Call) -> bool {
        match call {
            Call::AccountGet(_) | Call::AccountMethods(_) => true,
            Call::AccountEmailBegin(_)
            | Call::AccountEmailVerify(_)
            | Call::AccountEmailCreate(_)
            | Call::AccountEmailJoin(_) => self.emails.is_some(),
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
                    "\"Only this device\" is on. Turn it off to sign in.",
                ));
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
