// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The seam to the Capsule's backup: the broker checks that the caller is
//! the shell and that every folder is a full path (`proto::auth`), then
//! asks here. The backup itself is kept by the `backup` crate, which
//! depends on this one.

use isonomic_proto::backup::Backup as State;
use isonomic_proto::{Call, Reply, WireError};
use tokio::sync::broadcast;

use crate::agents::BoxFuture;

pub trait Backup: Send + Sync + 'static {
    /// Answer one `backup.*` call. `backup.now` and `backup.restore` take
    /// as long as a save or a fetch: the connection goes on meanwhile.
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, WireError>>;

    /// Every change of the backup from now on, progress included.
    fn changes(&self) -> Option<broadcast::Receiver<State>> {
        None
    }
}

/// An engine that keeps no backup.
pub struct NoBackup;

impl Backup for NoBackup {
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, WireError>> {
        Box::pin(async move { Err(crate::account::not_served(&call)) })
    }
}
