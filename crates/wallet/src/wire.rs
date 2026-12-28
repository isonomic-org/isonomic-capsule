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
//! The book follows the account: when it signs out or closes,
//! [`Wire::follow`] forgets it.

use std::sync::{Arc, Weak};

use broker::agents::BoxFuture;
use capsule_core::Clock;
use isonomic_proto::account::{AccountChange, ChangeKind};
use isonomic_proto::wallet::{
    check, Activity, PendingList, RequestId, Wallet as Shown, WalletChange,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::broadcast;

use crate::book::Book;
use crate::gate::{Effect, Operation};
use crate::send::Sender;
use crate::summary::{summary, NATIVE};
use crate::{Holder, Wallet, WalletError};

/// The wallet as the broker asks it.
pub struct Wire(Arc<Inner>);

struct Inner {
    wallet: Wallet,
    sender: Arc<dyn Sender>,
    clock: Arc<dyn Clock>,
    book: Book,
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
            book: Book::new(),
        }))
    }

    /// Forget the requests and the activity whenever the account leaves
    /// this computer, for as long as this service lasts. Needs a Tokio
    /// runtime; without one nothing is started.
    pub fn follow(&self, mut account: broadcast::Receiver<AccountChange>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let inner: Weak<Inner> = Arc::downgrade(&self.0);
        runtime.spawn(async move {
            loop {
                let left = match account.recv().await {
                    Ok(change) => matches!(change.what, ChangeKind::SignedOut | ChangeKind::Closed),
                    // A change was missed: whether it left is read again.
                    Err(broadcast::error::RecvError::Lagged(_)) => true,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                if left && inner.wallet.holder().ok().flatten().is_none() {
                    inner.book.forget();
                }
            }
        });
    }
}

impl Inner {
    /// The account signed in now; `account_refused` when nobody is.
    fn holder(&self) -> Result<Holder, WireError> {
        let holder = self.wallet.holder().map_err(wire_error)?;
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
        let sender = Arc::clone(&self.sender);
        let sent = tokio::task::spawn_blocking(move || sender.send(confirmed)).await;
        let sent = sent.unwrap_or(Err(crate::SendError::Unavailable("stopped".into())));
        let operation = sent.map_err(unavailable)?;
        let at = u64::try_from(self.clock.now_unix()).unwrap_or_default();
        Ok(Reply::WalletSent(approval.sent(operation, at)))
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
        match call {
            Call::WalletGet(_) => self.get().await,
            Call::WalletRequest(request) => {
                self.holder()?;
                let words = summary(&request.calls, NATIVE);
                let id = self.book.ask(new_id()?, app, request, words)?;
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
