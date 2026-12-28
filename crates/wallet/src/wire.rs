// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `wallet.*` calls the engine serves (`docs/interfaces/wallet.md` in
//! the SDK). The broker has checked the caller: an app with the `wallet`
//! capability reaches only `request` and `result`, for its own requests;
//! the rest are the window's.
//!
//! - `get` reads the [`Wallet`]: its address, and the chain when it may.
//! - `request`, `pending`, `result`, `decline` and `activity` are the
//!   [`Book`]'s.
//! - `approve` holds the request, checks the switch and the [`Sender`],
//!   asks for the person's touch ([`Gate`](crate::Gate)), then sends what
//!   was confirmed. Any refusal leaves the request waiting.
//!
//! The book is the account's: every call, and every change of the account
//! ([`Wire::follow`]), hands it to the account signed in now, and another
//! account starts with none of it.

use std::sync::{Arc, Weak};

use broker::agents::BoxFuture;
use capsule_core::Clock;
use isonomic_proto::account::AccountChange;
use isonomic_proto::wallet::{
    check, Activity, PendingList, RequestId, Wallet as Shown, WalletChange,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::broadcast;

use crate::book::Book;
use crate::gate::{Effect, Operation};
use crate::presence::PresenceError;
use crate::send::Sender;
use crate::summary::{summary, NATIVE};
use crate::{Holder, Wallet, WalletError};

/// The wallet as the broker asks it.
pub struct Wire(Arc<Inner>);

struct Inner {
    wallet: Wallet,
    sender: Arc<dyn Sender>,
    clock: Arc<dyn Clock>,
    book: Arc<Book>,
}

fn error(code: ErrorCode, message: impl Into<String>) -> WireError {
    WireError::new(code, message)
}

/// What a wallet that can't be shown or used answers.
fn wire_error(e: WalletError) -> WireError {
    match e {
        WalletError::NotSignedIn => error(ErrorCode::AccountRefused, e.to_string()),
        WalletError::Account(_) => error(ErrorCode::IdentityUnavailable, e.to_string()),
        WalletError::NoAddress | WalletError::Chain(_) => {
            error(ErrorCode::WalletUnavailable, e.to_string())
        }
        // This computer could not ask: nobody said no.
        WalletError::NotConfirmed(PresenceError::Unavailable(_)) => {
            error(ErrorCode::WalletUnavailable, e.to_string())
        }
        WalletError::NotConfirmed(_) => error(ErrorCode::WalletDeclined, e.to_string()),
    }
}

/// A new request's id: random, so no id from an earlier run or another
/// account names it.
fn new_id() -> Result<String, WireError> {
    let mut bytes = [0u8; 12];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| error(ErrorCode::Internal, "no random bytes for a request id"))?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("req-{hex}"))
}

impl Wire {
    /// Serve `wallet`, sending what the person approves with `sender`.
    pub fn new(wallet: Wallet, sender: Arc<dyn Sender>, clock: Arc<dyn Clock>) -> Self {
        Self(Arc::new(Inner {
            wallet,
            sender,
            clock,
            book: Arc::new(Book::new()),
        }))
    }

    /// Hand the book to the account signed in after each of its changes,
    /// so what waits is declined as soon as the account leaves, for as
    /// long as this service lasts. Needs a Tokio runtime; without one
    /// nothing is started.
    pub fn follow(&self, mut account: broadcast::Receiver<AccountChange>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let inner: Weak<Inner> = Arc::downgrade(&self.0);
        runtime.spawn(async move {
            loop {
                // A missed change is read again from the account.
                if let Err(broadcast::error::RecvError::Closed) = account.recv().await {
                    return;
                }
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                let _ = inner.hand_over();
            }
        });
    }
}

impl Inner {
    /// The account signed in now, to which the book is handed; none when
    /// nobody is.
    fn hand_over(&self) -> Result<Option<Holder>, WireError> {
        let holder = self.wallet.holder().map_err(wire_error)?;
        self.book
            .belongs_to(holder.as_ref().map(|h| h.account.as_str()));
        Ok(holder)
    }

    /// The account signed in now; `account_refused` when nobody is.
    fn holder(&self) -> Result<Holder, WireError> {
        let holder = self.hand_over()?;
        holder.ok_or_else(|| wire_error(WalletError::NotSignedIn))
    }

    /// The wallet now. A chain that can't be read leaves what it would
    /// say unknown, as offline: the address is still shown.
    async fn get(&self) -> Result<Reply, WireError> {
        let holder = self.holder()?;
        let (address, on_chain, balance) = match self.wallet.get().await {
            Ok(view) => (view.address, view.on_chain, view.balance),
            Err(WalletError::Chain(e)) => {
                capsule_core::log::line(&format!("wallet: the chain was not read ({e})"));
                (self.wallet.address().map_err(wire_error)?, None, None)
            }
            Err(e) => return Err(wire_error(e)),
        };
        Ok(Reply::Wallet(Shown {
            address: account::show_address(&address),
            on_chain: on_chain.unwrap_or(false),
            balance: balance.map(|value| NATIVE.amount(value)),
            key_store: holder.key_store,
        }))
    }

    /// The person's touch, then sign and send. Every refusal leaves the
    /// request waiting.
    async fn approve(&self, id: &str) -> Result<Reply, WireError> {
        let holder = self.holder()?;
        if !holder.built_in {
            let why = "Only the built-in wallet signs on this computer for now.";
            return Err(error(ErrorCode::AccountRefused, why));
        }
        let approval = self.book.approve(id)?;
        if !self.wallet.online() {
            let why = crate::REMOTE_OFF;
            return Err(error(ErrorCode::RemoteDisabled, why));
        }
        let unavailable = |e: crate::SendError| error(ErrorCode::WalletUnavailable, e.to_string());
        self.sender.ready().map_err(unavailable)?;
        let pending = &approval.pending;
        let operation = Operation {
            effect: Effect::MovesMoney,
            reason: touch_reason(&pending.summary),
            calls: pending.calls.clone(),
        };
        let confirmed = self.wallet.gate().confirm_async(operation).await;
        let confirmed = confirmed.map_err(wire_error)?;
        // From here the request stays held until what was sent is kept,
        // even if the window stops waiting: it can't be approved twice.
        let (sender, clock) = (Arc::clone(&self.sender), Arc::clone(&self.clock));
        let sending = tokio::task::spawn_blocking(move || {
            let operation = sender.send(confirmed)?;
            let at = u64::try_from(clock.now_unix()).unwrap_or_default();
            Ok(approval.sent(operation, at))
        });
        let stopped = || crate::SendError::Unavailable("the sending stopped".into());
        let sent = sending.await.unwrap_or_else(|_| Err(stopped()));
        sent.map(Reply::WalletSent).map_err(unavailable)
    }

    /// Wait until request `id` is decided, for `app` or the window.
    async fn result(&self, id: &str, app: Option<&str>) -> Result<Reply, WireError> {
        let mut outcome = self.book.result(id, app)?;
        let decided = outcome.wait_for(Option::is_some).await;
        let gone = || error(ErrorCode::NotFound, "no such wallet request");
        let decided = decided.map_err(|_| gone())?.clone().ok_or_else(gone)?;
        decided.map(Reply::WalletSent)
    }

    async fn answer(&self, app: Option<String>, call: Call) -> Result<Reply, WireError> {
        check(&call)?;
        self.hand_over()?;
        match call {
            Call::WalletGet(_) => self.get().await,
            Call::WalletRequest(request) => {
                let owner = self.holder()?.account;
                let words = summary(&request.calls, NATIVE);
                let id = self.book.ask(&owner, new_id()?, app, request, words)?;
                Ok(Reply::WalletRequest(RequestId { id }))
            }
            Call::WalletResult(RequestId { id }) => self.result(&id, app.as_deref()).await,
            Call::WalletPending(_) => Ok(Reply::WalletPending(PendingList {
                requests: self.book.pending(),
            })),
            Call::WalletApprove(RequestId { id }) => self.approve(&id).await,
            Call::WalletDecline(RequestId { id }) => {
                self.book.decline(&id).map(|()| Reply::Done {})
            }
            Call::WalletActivity(_) => Ok(Reply::WalletActivity(Activity {
                operations: self.book.activity(),
            })),
            other => Err(broker::account::not_served(&other)),
        }
    }
}

/// What the person's touch is asked for: "Isonomic is trying to send …".
fn touch_reason(summary: &str) -> String {
    let mut chars = summary.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl broker::Wallet for Wire {
    fn call(&self, app: Option<String>, call: Call) -> BoxFuture<'_, Result<Reply, WireError>> {
        let inner = Arc::clone(&self.0);
        Box::pin(async move { inner.answer(app, call).await })
    }

    fn changes(&self) -> Option<broadcast::Receiver<WalletChange>> {
        Some(self.0.book.changes())
    }
}
