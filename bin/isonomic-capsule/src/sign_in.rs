// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The person's Isonomic Account as the engine serves it (`account.*`).
//!
//! An ordinary build reads the account, signs in by email against the
//! sign-in service it was built with, makes Isonomic's built-in wallet with
//! the recovery kit, pairs a phone wallet by QR code once it has a
//! WalletConnect project ID, and signs out (`account::built_in`). A build
//! with the `test-sign-in` feature signs in by email against the stand-in
//! service on this computer, and with a wallet on a page it serves itself
//! (`account::service`), or, with a chain on this computer, on the
//! identity library's (`account::chain`).
//!
//! The account's wallet (`wallet.*`) is served beside it: it reads the
//! chain at `ISONOMIC_CHAIN_RPC` when one is set, and can't send yet.

use std::path::Path;
use std::sync::Arc;

use account::{built_in, phone, service, Accounts, PhoneSetup, Wire};
use gateway::Gateway;
use identity::IdentityService;

/// When the engine first looks for computers that joined the account, and
/// how often after that.
const JOINS_FIRST: std::time::Duration = std::time::Duration::from_secs(5);
const JOINS_EVERY: std::time::Duration = std::time::Duration::from_secs(120);

/// The account as the engine serves it: its wire, its wallet's, and who
/// the backups are for.
pub struct Served {
    pub wire: Arc<Wire>,
    pub wallet: Arc<wallet::Wire>,
    pub backups: crate::backups::Who,
}

/// The account kept in the Capsule at `root`, the ways to sign in, and its
/// wallet. "Only this device" is the gateway's switch for remote models.
pub fn serve(root: &Path, identity: IdentityService, gateway: Arc<Gateway>) -> Served {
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
    let engine = identity.clone();
    let (accounts, no_page) = service::open(root, service.as_ref(), identity, clock);
    for note in [note, no_page].into_iter().flatten() {
        crate::log(note);
    }
    // A phone wallet by QR code, through WalletConnect's relay, with the
    // project ID set when the engine starts, or else the one it was built
    // with.
    let project = std::env::var(phone::ENV_PROJECT_ID).ok();
    let project = project
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .or(built_in::walletconnect_project_id());
    let relay = std::env::var(phone::ENV_RELAY).ok();
    let setup = PhoneSetup::from_env(project, relay.as_deref(), &computer_name());
    if setup.project_id.is_none() {
        crate::log(format!(
            "sign-in: no {}, when built or now; a phone wallet is not set up",
            phone::ENV_PROJECT_ID
        ));
    }
    accounts.serve_phone(setup);
    let emails = service.map(|service| service.emails);
    let online = Arc::clone(&gateway);
    let wire = Wire::new(Arc::clone(&accounts), emails, move || {
        online.remote_models_on()
    });
    // A computer that joined the account elsewhere is told to the window.
    wire.watch_joins(JOINS_FIRST, JOINS_EVERY);
    let wallet = wallet(Arc::clone(&accounts), gateway);
    if let Some(changes) = broker::Account::changes(&wire) {
        wallet.follow(changes);
    }
    let wire = Arc::new(wire);
    let account = Arc::new(crate::backups::account::BackupAccount {
        accounts,
        wire: Arc::clone(&wire),
        presence: wallet::system_presence(),
    });
    Served {
        wire,
        wallet: Arc::new(wallet),
        backups: crate::backups::Who {
            identity: engine,
            account,
        },
    }
}

/// The wallet of the account in `accounts`, reading the chain while
/// "Only this device" is off.
fn wallet(accounts: Arc<Accounts>, gateway: Arc<Gateway>) -> wallet::Wire {
    let chain = wallet::Rpc::from_env(|name| std::env::var(name).ok()).unwrap_or_else(|e| {
        crate::log(format!("wallet: {} can't be used ({e})", wallet::ENV_RPC));
        None
    });
    let read = wallet::Wallet::new(
        wallet::system_presence(),
        Arc::new(wallet::SignedInAccount(accounts)),
        chain,
        Arc::new(move || gateway.remote_models_on()),
    );
    let clock = Arc::new(capsule_core::SystemClock);
    wallet::Wire::new(read, Arc::new(wallet::NotLive), clock)
}

/// This computer's name, as the system has it, without `.local`.
fn computer_name() -> String {
    let mut name = [0u8; 256];
    // SAFETY: the buffer is as long as said, and gethostname writes no
    // further.
    let got = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) };
    let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    let name = match got {
        0 => String::from_utf8_lossy(&name[..end]).into_owned(),
        _ => String::new(),
    };
    let name = name
        .strip_suffix(".local")
        .unwrap_or(&name)
        .trim()
        .to_string();
    if name.is_empty() {
        "This computer".to_string()
    } else {
        name
    }
}
