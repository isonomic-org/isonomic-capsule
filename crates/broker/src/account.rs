// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The seam to the person's Isonomic Account: the broker checks that the
//! caller is the shell (`proto::auth`), then asks here. The account itself
//! is kept by the `account` crate, which depends on this one.

use isonomic_proto::account::AccountChange;
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use tokio::sync::broadcast;

use crate::agents::BoxFuture;

pub trait Account: Send + Sync + 'static {
    /// Answer one `account.*` call.
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, WireError>>;

    /// Changes to the account from now on, each sent once it is kept.
    fn changes(&self) -> Option<broadcast::Receiver<AccountChange>> {
        None
    }
}

/// An engine that keeps no account.
pub struct NoAccount;

impl Account for NoAccount {
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, WireError>> {
        Box::pin(async move { Err(not_served(&call)) })
    }
}

/// The answer to a call this engine does not serve.
pub fn not_served(call: &Call) -> WireError {
    WireError::new(
        ErrorCode::UnknownMethod,
        format!("this engine does not serve {} yet", call.method()),
    )
}
