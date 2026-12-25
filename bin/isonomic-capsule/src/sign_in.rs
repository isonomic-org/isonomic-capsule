// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The person's Isonomic Account as the engine serves it (`account.*`).
//!
//! No sign-in page and no email sign-in service exist yet, so an ordinary
//! build only reads the account. A build with the `test-sign-in` feature
//! signs in by email against the stand-in service on this computer, and with
//! a wallet on a page it serves itself (`account::service`), or, with a
//! chain on this computer, on the identity library's (`account::chain`).

use std::path::Path;
use std::sync::Arc;

use account::{service, Wire};
use gateway::Gateway;
use identity::IdentityService;

/// When the engine first looks for computers that joined the account, and
/// how often after that.
const JOINS_FIRST: std::time::Duration = std::time::Duration::from_secs(5);
const JOINS_EVERY: std::time::Duration = std::time::Duration::from_secs(120);

/// The account kept in the Capsule at `root`, and the ways to sign in.
/// "Only this device" is the gateway's switch for remote models.
pub fn serve(root: &Path, identity: IdentityService, gateway: Arc<Gateway>) -> Arc<Wire> {
    let clock = Arc::new(capsule_core::SystemClock);
    let port = std::env::var(service::ENV_TEST_PORT).ok();
    let chain = std::env::var(service::ENV_TEST_CHAIN).ok();
    let url = std::env::var(service::ENV_TEST_URL).ok();
    let key = std::env::var(service::ENV_TEST_KEY).ok();
    let (service, note) = service::choose_from(
        port.as_deref(),
        chain.as_deref(),
        url.as_deref(),
        key.as_deref(),
    );
    let (accounts, no_page) = service::open(root, service.as_ref(), identity, clock);
    for note in [note, no_page].into_iter().flatten() {
        crate::log(note);
    }
    let emails = service.map(|service| service.emails);
    let wire = Wire::new(accounts, emails, move || gateway.remote_models_on());
    // A computer that joined the account elsewhere is told to the window.
    wire.watch_joins(JOINS_FIRST, JOINS_EVERY);
    Arc::new(wire)
}
