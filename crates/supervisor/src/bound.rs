// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The upper bound on the tests' waits for something that is on its way:
//! a wait that would never end fails its test instead of holding the run.
//! Nothing waits on the bound to decide anything; it only ends a test that
//! has already failed.

use std::future::Future;
use std::time::Duration;

/// Far past anything a passing test waits for, even on a loaded machine.
/// A safety net on the wall clock only: no test reads it to decide.
pub(crate) const BOUND: Duration = Duration::from_secs(60);

/// `wait`, or a failure naming `what` once `BOUND` has passed.
pub(crate) async fn within<T>(what: &str, wait: impl Future<Output = T>) -> T {
    tokio::time::timeout(BOUND, wait)
        .await
        .unwrap_or_else(|_| panic!("{what} did not happen within {BOUND:?}"))
}
