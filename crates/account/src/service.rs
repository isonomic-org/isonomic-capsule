// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which email sign-in service the engine asks.
//!
//! The real one does not exist yet, so an ordinary build has none and does
//! not serve the email calls. A build with the `test-sign-in` feature asks
//! the stand-in on this computer, a program for test accounts that protects
//! nothing. An ordinary build refuses the stand-in whatever its
//! environment says: its code is not in it.

use std::sync::Arc;

use iam_email_login::Service;

/// The variable that names the stand-in's port on 127.0.0.1, when it is
/// not the usual one. Read only by a build with `test-sign-in`.
pub const ENV_TEST_PORT: &str = "ISONOMIC_TEST_SIGN_IN_PORT";

/// Opens the way to the service, once for each call.
pub type Connect = Arc<dyn Fn() -> Box<dyn Service> + Send + Sync>;

/// The page to sign in on with a wallet: in a test build, one this engine
/// serves on 127.0.0.1; in an ordinary build none, since the real one does
/// not exist yet. Call it on the runtime.
pub fn page() -> Result<Option<crate::Page>, String> {
    #[cfg(feature = "test-sign-in")]
    return crate::test_page::serve().map(Some);
    #[cfg(not(feature = "test-sign-in"))]
    Ok(None)
}

/// The service for this build, given [`ENV_TEST_PORT`]'s value, and the
/// line to log, if any.
pub fn choose(port: Option<&str>) -> (Option<Connect>, Option<String>) {
    pick(port.map(str::trim).filter(|p| !p.is_empty()))
}

#[cfg(feature = "test-sign-in")]
fn pick(port: Option<&str>) -> (Option<Connect>, Option<String>) {
    let port = match port.map(str::parse::<u16>) {
        None => email_login_test::PORT,
        Some(Ok(port)) if port != 0 => port,
        Some(_) => {
            let note = format!("sign-in: {ENV_TEST_PORT} is not a port; email sign-in is off");
            return (None, Some(note));
        }
    };
    let connect: Connect = Arc::new(move || Box::new(email_login_test::LocalService::new(port)));
    let note =
        format!("sign-in: TEST BUILD, test accounts only, asking the stand-in at 127.0.0.1:{port}");
    (Some(connect), Some(note))
}

/// What a build without `test-sign-in` answers. Tested in every build.
#[cfg(any(test, not(feature = "test-sign-in")))]
fn refuse(port: Option<&str>) -> (Option<Connect>, Option<String>) {
    let refused = |_| {
        format!("sign-in: {ENV_TEST_PORT} refused: this build takes no stand-in sign-in service")
    };
    (None, port.map(refused))
}

#[cfg(not(feature = "test-sign-in"))]
use refuse as pick;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_build_refuses_the_stand_in() {
        let (service, note) = refuse(None);
        assert!(service.is_none() && note.is_none());
        let (service, note) = refuse(Some("47620"));
        assert!(service.is_none());
        assert!(note.unwrap().contains("refused"));
    }

    #[cfg(feature = "test-sign-in")]
    #[test]
    fn a_test_build_asks_the_stand_in_and_says_so() {
        for (port, at) in [
            (None, "127.0.0.1:47620"),
            (Some(" 5000 "), "127.0.0.1:5000"),
        ] {
            let (service, note) = choose(port);
            assert!(service.is_some());
            let note = note.unwrap();
            assert!(note.contains("TEST BUILD") && note.contains(at), "{note}");
        }
        for wrong in ["0", "70000", "example.com:80"] {
            assert!(choose(Some(wrong)).0.is_none(), "{wrong}");
        }
    }
}
