// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a build is given when it is built, never when it runs: the
//! address and key of the sign-in service that a build people download
//! asks, and the WalletConnect project ID a phone wallet connects with.
//!
//! Set them in the environment of the build, as with
//! `ISONOMIC_SIGN_IN_URL=https://… ISONOMIC_SIGN_IN_KEY=… cargo build --release`.
//! A value that is empty or only spaces counts as not given, and a build
//! given none of them works as before: no email sign-in, and a phone
//! wallet that is not set up.
//!
//! The service's address is never taken at run time. The service's word
//! that it is the sign-in service is all the app checks today, so nothing a
//! person, a file or a link gives the app may name another one.
//!
//! The identity library's client takes only a service that says it is for
//! test accounts, so until it has a way for real accounts, every account
//! made through this is a test account on that service.

use std::fmt;

// A release build without `test-sign-in` must not have the identity
// library's test calls: they take plain HTTP on 127.0.0.1 and reach paths
// only tests may use. Tests and debug builds may have them through a
// dev-dependency, so only an optimised build is checked.
#[cfg(not(any(feature = "test-sign-in", debug_assertions)))]
const _: () = assert!(
    !iam_email_login::TEST_CALLS,
    "a release build without test-sign-in has the identity library's test calls"
);

/// The variable that gives a build the sign-in service's address:
/// `https://` and a host.
pub const ENV_SIGN_IN_URL: &str = "ISONOMIC_SIGN_IN_URL";
/// The variable that gives it the key the service asks for. It is in the
/// built program as plain text, so it is not a secret: it only tells the
/// service which app is asking.
pub const ENV_SIGN_IN_KEY: &str = "ISONOMIC_SIGN_IN_KEY";
/// The variable that gives it the WalletConnect project ID; the same name
/// as at run time ([`crate::phone::ENV_PROJECT_ID`]).
pub const ENV_PROJECT_ID: &str = crate::phone::ENV_PROJECT_ID;

/// The sign-in service a build was given.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SignInService {
    /// `https://` and a host, as given.
    pub url: &'static str,
    pub key: &'static str,
}

/// The key is left out, all the same.
impl fmt::Debug for SignInService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("SignInService");
        out.field("url", &self.url).finish_non_exhaustive()
    }
}

/// The sign-in service this build was given, if any.
///
/// # Errors
///
/// The line to log when only one of the address and the key was given.
pub fn sign_in_service() -> Result<Option<SignInService>, String> {
    pair(
        option_env!("ISONOMIC_SIGN_IN_URL"),
        option_env!("ISONOMIC_SIGN_IN_KEY"),
    )
}

/// The WalletConnect project ID this build was given, if any.
#[must_use]
pub fn walletconnect_project_id() -> Option<&'static str> {
    given(option_env!("ISONOMIC_WALLETCONNECT_PROJECT_ID"))
}

fn given(value: Option<&'static str>) -> Option<&'static str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

fn pair(
    url: Option<&'static str>,
    key: Option<&'static str>,
) -> Result<Option<SignInService>, String> {
    match (given(url), given(key)) {
        (Some(url), Some(key)) => Ok(Some(SignInService { url, key })),
        (None, None) => Ok(None),
        (Some(_), None) => Err(half(ENV_SIGN_IN_URL, ENV_SIGN_IN_KEY)),
        (None, Some(_)) => Err(half(ENV_SIGN_IN_KEY, ENV_SIGN_IN_URL)),
    }
}

fn half(with: &str, without: &str) -> String {
    format!("sign-in: built with {with} but without {without}; email sign-in is off")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_halves_or_neither() {
        let url = "https://login.example.com";
        let both = pair(Some(url), Some(" k ")).unwrap().unwrap();
        assert_eq!((both.url, both.key), (url, "k"));
        assert_eq!(pair(None, None), Ok(None));
        assert_eq!(pair(Some(" "), Some("")), Ok(None));
        assert!(pair(Some(url), None).unwrap_err().contains(ENV_SIGN_IN_KEY));
        assert!(pair(None, Some("k")).unwrap_err().contains(ENV_SIGN_IN_URL));
    }

    #[test]
    fn the_key_is_never_shown() {
        let service = SignInService {
            url: "https://login.example.com",
            key: "secret-key",
        };
        assert!(!format!("{service:?}").contains("secret-key"));
    }

    #[test]
    fn an_empty_project_id_is_none() {
        assert_eq!(given(Some("  ")), None);
        assert_eq!(given(Some(" abc ")), Some("abc"));
        assert_eq!(given(None), None);
    }
}
