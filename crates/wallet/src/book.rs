// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The wallet's book: the requests asked of the person, waiting or
//! decided, and the operations sent. Each change is told once it is kept
//! (`wallet_change`).
//!
//! A request is decided once, by the window: approved (its operation sent)
//! or declined. While it is being approved, the person's touch and the
//! sending take a while; it can be neither approved again nor declined
//! meanwhile. Its asker waits on [`Book::result`] and hears the outcome
//! once, whenever it asks.
//!
//! Kept in memory for the account signed in now: when it leaves the
//! computer, [`Book::forget`] declines what waits and drops the rest.

use std::collections::HashSet;
use std::sync::Mutex;

use isonomic_proto::agents::AppId;
use isonomic_proto::wallet::{
    Operation, OperationState, Pending, Request, Sent, WalletChange, WalletChangeKind,
};
use isonomic_proto::{ErrorCode, WireError};
use tokio::sync::{broadcast, watch};

/// What a request came to: sent, or the error its asker hears.
pub(crate) type Outcome = Result<Sent, WireError>;

/// The most requests one asker may have waiting at once.
pub const MAX_WAITING: usize = 16;
/// How many decided requests are kept for their askers to read.
const KEEP_DECIDED: usize = 64;
/// How many operations the activity keeps, newest first.
const KEEP_ACTIVITY: usize = 200;

struct Asked {
    pending: Pending,
    /// `None` while it waits for the person.
    outcome: watch::Sender<Option<Outcome>>,
}

impl Asked {
    fn is_waiting(&self) -> bool {
        self.outcome.borrow().is_none()
    }

    fn asked_by(&self, asker: Option<&str>) -> bool {
        asker.is_none() || self.pending.app.as_ref().map(AppId::as_str) == asker
    }
}

#[derive(Default)]
struct Shelf {
    /// Oldest first.
    requests: Vec<Asked>,
    /// Requests being approved now.
    approving: HashSet<String>,
    /// Newest first.
    activity: Vec<Operation>,
}

impl Shelf {
    /// Where request `id` is, as `asker` reaches it: an app only its own,
    /// the window (`None`) any.
    fn at(&self, id: &str, asker: Option<&str>) -> Result<usize, WireError> {
        self.requests
            .iter()
            .position(|a| a.pending.id == id && a.asked_by(asker))
            .ok_or_else(|| WireError::new(ErrorCode::NotFound, "no such wallet request"))
    }

    /// Where request `id` is, while the window may still decide it.
    fn undecided(&self, id: &str) -> Result<usize, WireError> {
        let at = self.at(id, None)?;
        if !self.requests[at].is_waiting() {
            return Err(refused("That request was already decided."));
        }
        if self.approving.contains(id) {
            return Err(refused("That request is being approved."));
        }
        Ok(at)
    }

    /// Drop the oldest decided requests past what is kept.
    fn prune(&mut self) {
        let decided = self.requests.iter().filter(|a| !a.is_waiting()).count();
        let mut over = decided.saturating_sub(KEEP_DECIDED);
        self.requests.retain(|a| {
            let drop = over > 0 && !a.is_waiting();
            over -= usize::from(drop);
            !drop
        });
    }
}

fn refused(why: &str) -> WireError {
    WireError::new(ErrorCode::AccountRefused, why)
}

/// The requests and the activity, and who hears of their changes.
pub(crate) struct Book {
    shelf: Mutex<Shelf>,
    changes: broadcast::Sender<WalletChange>,
}

impl Book {
    pub(crate) fn new() -> Self {
        Self {
            shelf: Mutex::default(),
            changes: broadcast::channel(64).0,
        }
    }

    fn shelf(&self) -> std::sync::MutexGuard<'_, Shelf> {
        self.shelf
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn changes(&self) -> broadcast::Receiver<WalletChange> {
        self.changes.subscribe()
    }

    fn tell(&self, what: WalletChangeKind, request: Option<&str>, operation: Option<&str>) {
        let _ = self.changes.send(WalletChange {
            what,
            request: request.map(str::to_string),
            operation: operation.map(str::to_string),
        });
    }

    /// Keep a request from `app` (`None`: the window) under a new `id`,
    /// and tell the window it waits.
    pub(crate) fn ask(
        &self,
        id: String,
        app: Option<String>,
        request: Request,
        summary: String,
    ) -> Result<String, WireError> {
        let mut shelf = self.shelf();
        let asker = app.as_deref();
        let same =
            |a: &&Asked| a.is_waiting() && a.pending.app.as_ref().map(AppId::as_str) == asker;
        if shelf.requests.iter().filter(same).count() >= MAX_WAITING {
            return Err(WireError::new(
                ErrorCode::RateLimited,
                "Too many requests are waiting for the person. Wait until they are decided.",
            ));
        }
        let pending = Pending {
            id: id.clone(),
            app: app.as_deref().map(AppId::from),
            reason: request.reason,
            summary,
            calls: request.calls,
            fee: None,
        };
        let outcome = watch::channel(None).0;
        shelf.requests.push(Asked { pending, outcome });
        self.tell(WalletChangeKind::RequestWaiting, Some(&id), None);
        Ok(id)
    }

    /// The outcome of request `id` as `asker` reaches it, once it is
    /// decided.
    pub(crate) fn result(
        &self,
        id: &str,
        asker: Option<&str>,
    ) -> Result<watch::Receiver<Option<Outcome>>, WireError> {
        let shelf = self.shelf();
        let at = shelf.at(id, asker)?;
        Ok(shelf.requests[at].outcome.subscribe())
    }

    /// The requests waiting for the person, oldest first.
    pub(crate) fn pending(&self) -> Vec<Pending> {
        let shelf = self.shelf();
        let waiting = shelf.requests.iter().filter(|a| a.is_waiting());
        waiting.map(|a| a.pending.clone()).collect()
    }

    /// The operations sent, newest first.
    pub(crate) fn activity(&self) -> Vec<Operation> {
        self.shelf().activity.clone()
    }

    /// Hold request `id` while it is approved, so nothing else decides it
    /// meanwhile. The hold ends when the [`Approval`] is dropped.
    pub(crate) fn approve(&self, id: &str) -> Result<Approval<'_>, WireError> {
        let mut shelf = self.shelf();
        let at = shelf.undecided(id)?;
        let pending = shelf.requests[at].pending.clone();
        shelf.approving.insert(id.to_string());
        Ok(Approval {
            book: self,
            pending,
        })
    }

    /// The window declines request `id`: its asker hears `wallet_declined`.
    pub(crate) fn decline(&self, id: &str) -> Result<(), WireError> {
        let mut shelf = self.shelf();
        let at = shelf.undecided(id)?;
        let declined = WireError::new(ErrorCode::WalletDeclined, "The request was declined.");
        shelf.requests[at].outcome.send_replace(Some(Err(declined)));
        shelf.prune();
        self.tell(WalletChangeKind::RequestEnded, Some(id), None);
        Ok(())
    }

    /// The account left this computer (signed out or closed): every
    /// waiting request answers `wallet_declined`, and the requests and the
    /// activity go with the account.
    pub(crate) fn forget(&self) {
        let mut shelf = self.shelf();
        let message = "The account left this computer. Nothing was signed.";
        for asked in shelf.requests.iter().filter(|a| a.is_waiting()) {
            let left = WireError::new(ErrorCode::WalletDeclined, message);
            asked.outcome.send_replace(Some(Err(left)));
            self.tell(
                WalletChangeKind::RequestEnded,
                Some(&asked.pending.id),
                None,
            );
        }
        *shelf = Shelf::default();
    }
}

/// A request held while the window approves it.
pub(crate) struct Approval<'a> {
    book: &'a Book,
    pub(crate) pending: Pending,
}

impl Approval<'_> {
    /// The operation went to the chain at `at` (Unix seconds): it joins
    /// the activity and the asker hears it was sent. Nothing is kept if
    /// the account left meanwhile.
    pub(crate) fn sent(self, operation: String, at: u64) -> Sent {
        let sent = Sent { operation };
        let mut shelf = self.book.shelf();
        let id = self.pending.id.as_str();
        if let Ok(found) = shelf.at(id, None) {
            shelf.activity.insert(
                0,
                Operation {
                    operation: sent.operation.clone(),
                    state: OperationState::Sent,
                    app: self.pending.app.clone(),
                    summary: self.pending.summary.clone(),
                    at,
                },
            );
            shelf.activity.truncate(KEEP_ACTIVITY);
            shelf.requests[found]
                .outcome
                .send_replace(Some(Ok(sent.clone())));
            shelf.prune();
            let operation = Some(sent.operation.as_str());
            self.book
                .tell(WalletChangeKind::RequestEnded, Some(id), operation);
        }
        sent
    }
}

impl Drop for Approval<'_> {
    fn drop(&mut self) {
        self.book.shelf().approving.remove(&self.pending.id);
    }
}
