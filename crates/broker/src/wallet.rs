// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The seam to the account's wallet: the broker checks who may make the
//! call (`proto::auth`: an app with the `wallet` capability asks and waits
//! for its own requests; everything else is the window's), then asks here.
//! The wallet itself is kept by the `wallet` crate, which depends on this
//! one.

use isonomic_proto::wallet::WalletChange;
use isonomic_proto::{Call, Reply, WireError};
use tokio::sync::broadcast;

use crate::account::not_served;
use crate::agents::BoxFuture;

pub trait Wallet: Send + Sync + 'static {
    /// Answer one `wallet.*` call from the app with id `app`, or from the
    /// window when `None`. `wallet.result` and `wallet.approve` wait for the person:
    /// the connection goes on meanwhile.
    fn call(&self, app: Option<String>, call: Call) -> BoxFuture<'_, Result<Reply, WireError>>;

    /// Every change of the wallet from now on.
    fn changes(&self) -> Option<broadcast::Receiver<WalletChange>> {
        None
    }
}

/// An engine that keeps no wallet.
pub struct NoWallet;

impl Wallet for NoWallet {
    fn call(&self, _: Option<String>, call: Call) -> BoxFuture<'_, Result<Reply, WireError>> {
        Box::pin(async move { Err(not_served(&call)) })
    }
}
