// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The person's Isonomic Account as the engine serves it (`account.*`).
//!
//! No sign-in page and no email sign-in service exist yet, so an ordinary
//! build only reads the account. A build with the `test-sign-in` feature
//! signs in by email against the stand-in service on this computer, and with
//! a wallet on a page it serves itself (`account::service`).

use std::path::Path;
use std::sync::Arc;

use account::{service, Accounts, Wire};
use gateway::Gateway;
use identity::IdentityService;

/// The account kept in the Capsule at `root`, and the ways to sign in.
/// "Only this device" is the gateway's switch for remote models.
pub fn serve(root: &Path, identity: IdentityService, gateway: Arc<Gateway>) -> Arc<Wire> {
    let clock = Arc::new(capsule_core::SystemClock);
    let page = service::page().unwrap_or_else(|e| {
        crate::log(format!("sign-in: no page to sign in with a wallet ({e})"));
        None
    });
    let accounts = Accounts::open(root, page, identity, clock);
    let port = std::env::var(service::ENV_TEST_PORT).ok();
    let (service, note) = service::choose(port.as_deref());
    if let Some(note) = note {
        crate::log(note);
    }
    Arc::new(Wire::new(accounts, service, move || {
        gateway.remote_models_on()
    }))
}
