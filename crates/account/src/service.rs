// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which sign-in service the engine asks.
//!
//! The real one does not exist yet, so an ordinary build has none and does
//! not serve the calls that sign in. A build with the `test-sign-in` feature asks
//! the stand-in on this computer, a program for test accounts that protects
//! nothing, or a hosted test service that says it is in test mode. An ordinary build refuses the stand-in whatever its
//! environment says: its code is not in it.

use std::path::Path;
use std::sync::Arc;

use capsule_core::Clock;
use iam_email_login::Service as EmailService;
use identity::{IdentityService, WalletLogs};

use crate::Accounts;
#[cfg(feature = "test-sign-in")]
use wallet_login_test::{Chain, ChainError, LocalChain};

/// The variable that names the stand-in's port on 127.0.0.1, when it is
/// not the usual one. Read only by a build with `test-sign-in`.
pub const ENV_TEST_PORT: &str = "ISONOMIC_TEST_SIGN_IN_PORT";

/// The variable that names a hosted test sign-in service, `https://` and a
/// host, in place of the stand-in. Read only by a build with `test-sign-in`,
/// and only with [`ENV_TEST_KEY`].
pub const ENV_TEST_URL: &str = "ISONOMIC_TEST_SIGN_IN_URL";

/// The variable that holds that service's test key. Never logged.
pub const ENV_TEST_KEY: &str = "ISONOMIC_TEST_SIGN_IN_KEY";

/// The variable that names the file `devnet.json` of a chain on this
/// computer. A test build then signs in with wallets whose accounts are on
/// it, and with no wallet otherwise known to the stand-in.
pub const ENV_TEST_CHAIN: &str = "ISONOMIC_TEST_CHAIN";

/// Opens the way to the service's email side, once for each call.
pub type Connect = Arc<dyn Fn() -> Box<dyn EmailService> + Send + Sync>;

/// The sign-in service: the way to its email side, and the key logs of
/// wallet accounts it keeps.
pub struct Service {
    pub emails: Connect,
    pub wallets: Arc<dyn WalletLogs>,
    /// A chain that holds wallets' accounts, in place of `wallets`.
    #[cfg(feature = "test-sign-in")]
    pub chain: Option<crate::chain::Open>,
}

/// The account kept in the Capsule at `root`, and what to log, if anything.
/// In a test build with a `service` it has a page to sign in on with a
/// wallet, which this engine serves on 127.0.0.1. An ordinary build has
/// none: the real one does not exist yet. Call it on the runtime.
pub fn open(
    root: &Path,
    service: Option<&Service>,
    identity: IdentityService,
    clock: Arc<dyn Clock>,
) -> (Arc<Accounts>, Option<String>) {
    #[cfg(feature = "test-sign-in")]
    if let Some(service) = service {
        if let Some(chain) = &service.chain {
            let chain = Arc::clone(chain);
            return (Accounts::open_on_chain(root, chain, identity, clock), None);
        }
        let logs = Arc::clone(&service.wallets);
        return match crate::test_page::bind() {
            Ok((listener, page)) => {
                let accounts = Accounts::open_with(root, Some(page), Some(logs), identity, clock);
                crate::test_page::serve(listener, &accounts);
                (accounts, None)
            }
            Err(e) => {
                let note = format!("sign-in: no page to sign in with a wallet ({e})");
                (Accounts::open(root, None, identity, clock), Some(note))
            }
        };
    }
    #[cfg(not(feature = "test-sign-in"))]
    let _ = service;
    (Accounts::open(root, None, identity, clock), None)
}

/// The service for this build, given the values of [`ENV_TEST_PORT`] and
/// [`ENV_TEST_CHAIN`], and the line to log, if any.
pub fn choose(port: Option<&str>, chain: Option<&str>) -> (Option<Service>, Option<String>) {
    choose_from(port, chain, None, None)
}

/// As [`choose`], with the values of [`ENV_TEST_URL`] and [`ENV_TEST_KEY`]
/// too. A hosted service is asked whether it is in test mode first.
pub fn choose_from(
    port: Option<&str>,
    chain: Option<&str>,
    url: Option<&str>,
    key: Option<&str>,
) -> (Option<Service>, Option<String>) {
    let set = |value: Option<&'_ str>| {
        value
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    if let Some(url) = set(url) {
        return hosted(&url, set(key).as_deref(), set(chain).as_deref());
    }
    pick(set(port).as_deref(), set(chain).as_deref())
}

#[cfg(feature = "test-sign-in")]
fn hosted(url: &str, key: Option<&str>, chain: Option<&str>) -> (Option<Service>, Option<String>) {
    if chain.is_some() {
        let note =
            format!("sign-in: {ENV_TEST_URL} and {ENV_TEST_CHAIN} together; signing in is off");
        return (None, Some(note));
    }
    let Some(key) = key else {
        let note = format!("sign-in: {ENV_TEST_URL} without {ENV_TEST_KEY}; signing in is off");
        return (None, Some(note));
    };
    let at = match email_login_test::HostedService::connect(url, key) {
        Ok(at) => at,
        Err(e) => {
            let note =
                format!("sign-in: the hosted test service is not taken ({e}); signing in is off");
            return (None, Some(note));
        }
    };
    let emails = at.clone();
    let service = Service {
        emails: Arc::new(move || Box::new(emails.clone())),
        wallets: Arc::new(crate::test_logs::TestLogs::Hosted(at)),
        chain: None,
    };
    let note = "sign-in: TEST BUILD, test accounts only, asking a hosted test service";
    (Some(service), Some(note.to_string()))
}

#[cfg(not(feature = "test-sign-in"))]
fn hosted(_: &str, _: Option<&str>, _: Option<&str>) -> (Option<Service>, Option<String>) {
    let note =
        format!("sign-in: {ENV_TEST_URL} refused: this build takes no stand-in sign-in service");
    (None, Some(note))
}

#[cfg(feature = "test-sign-in")]
fn pick(port: Option<&str>, chain: Option<&str>) -> (Option<Service>, Option<String>) {
    let port = match port.map(str::parse::<u16>) {
        None => email_login_test::PORT,
        Some(Ok(port)) if port != 0 => port,
        Some(_) => {
            let note = format!("sign-in: {ENV_TEST_PORT} is not a port; signing in is off");
            return (None, Some(note));
        }
    };
    let service = Service {
        emails: Arc::new(move || Box::new(email_login_test::LocalService::new(port))),
        wallets: Arc::new(crate::test_logs::TestLogs::Local(port)),
        chain: chain.map(|file| {
            let file = std::path::PathBuf::from(file);
            // Opened for each use: the chain may start after the engine.
            let open = move || -> Result<Box<dyn Chain>, ChainError> {
                Ok(Box::new(LocalChain::open(&file)?))
            };
            Arc::new(open) as crate::chain::Open
        }),
    };
    let wallets = match chain {
        Some(_) => ", with wallets on the chain that ISONOMIC_TEST_CHAIN names",
        None => "",
    };
    let note = format!(
        "sign-in: TEST BUILD, test accounts only, asking the stand-in at 127.0.0.1:{port}{wallets}"
    );
    (Some(service), Some(note))
}

/// What a build without `test-sign-in` answers. Tested in every build.
#[cfg(any(test, not(feature = "test-sign-in")))]
fn refuse(port: Option<&str>, chain: Option<&str>) -> (Option<Service>, Option<String>) {
    let named = port
        .map(|_| ENV_TEST_PORT)
        .or(chain.map(|_| ENV_TEST_CHAIN));
    let refused =
        |name| format!("sign-in: {name} refused: this build takes no stand-in sign-in service");
    (None, named.map(refused))
}

#[cfg(not(feature = "test-sign-in"))]
use refuse as pick;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_build_refuses_the_stand_in() {
        let (service, note) = refuse(None, None);
        assert!(service.is_none() && note.is_none());
        for (port, chain) in [(Some("47620"), None), (None, Some("/tmp/devnet.json"))] {
            let (service, note) = refuse(port, chain);
            assert!(service.is_none());
            assert!(note.unwrap().contains("refused"));
        }
    }

    #[cfg(feature = "test-sign-in")]
    #[test]
    fn a_test_build_asks_the_stand_in_and_says_so() {
        for (port, at) in [
            (None, "127.0.0.1:47620"),
            (Some(" 5000 "), "127.0.0.1:5000"),
        ] {
            let (service, note) = choose(port, None);
            assert!(service.is_some());
            let note = note.unwrap();
            assert!(note.contains("TEST BUILD") && note.contains(at), "{note}");
        }
        for wrong in ["0", "70000", "example.com:80"] {
            assert!(choose(Some(wrong), None).0.is_none(), "{wrong}");
        }
    }

    #[cfg(feature = "test-sign-in")]
    #[test]
    fn a_hosted_service_needs_its_key_and_no_chain_and_says_why_not() {
        let url = Some("https://login.example.com");
        let (service, note) = choose_from(None, None, url, None);
        assert!(service.is_none());
        assert!(note.unwrap().contains(ENV_TEST_KEY));
        let (service, note) = choose_from(None, Some("/tmp/devnet.json"), url, Some("k"));
        assert!(service.is_none());
        assert!(note.unwrap().contains(ENV_TEST_CHAIN));
        // Nothing answers there, so it is not taken.
        let (service, note) = choose_from(None, None, Some("http://127.0.0.1:1"), Some("k"));
        assert!(service.is_none());
        assert!(note.unwrap().contains("not taken"));
    }
}
