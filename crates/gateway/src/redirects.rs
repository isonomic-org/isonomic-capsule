// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where a model download may be sent on to. A catalogue's address often
//! hands the file over to another server; the download follows only a few
//! such hops, only to encrypted addresses, and never to an address that
//! carries a user name or password. A download that began on this
//! computer's own plain address (a local mirror) may stay on such
//! addresses, and goes nowhere else in the clear.
//!
//! Following a hop changes nothing about what is accepted: the file must
//! still be the catalogue's size and match its checksum.

use std::net::IpAddr;

use reqwest::redirect::{Attempt, Policy};
use reqwest::Url;

/// The most hops one download follows.
pub const MAX_REDIRECTS: usize = 5;

/// Why a download did not follow a hop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the server sent the download on too many times")]
    TooMany,
    #[error("the server sent the download on to an unencrypted address")]
    Unencrypted,
    #[error("the server sent the download on to an address with a user name or password")]
    Credentials,
}

/// Whether a download that went through `previous` may go on to `next`.
///
/// `previous` is the catalogue's address and every hop followed so far.
pub fn check(previous: &[Url], next: &Url) -> Result<(), Refused> {
    if previous.len() > MAX_REDIRECTS {
        return Err(Refused::TooMany);
    }
    if !next.username().is_empty() || next.password().is_some() {
        return Err(Refused::Credentials);
    }
    match next.scheme() {
        "https" => Ok(()),
        "http" if local(next) && previous.iter().all(|u| u.scheme() == "http" && local(u)) => {
            Ok(())
        }
        _ => Err(Refused::Unencrypted),
    }
}

/// Whether `url` names this computer.
pub(crate) fn local(url: &Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    }
}

fn policy() -> Policy {
    Policy::custom(
        |attempt: Attempt| match check(attempt.previous(), attempt.url()) {
            Ok(()) => attempt.follow(),
            Err(refused) => attempt.error(refused),
        },
    )
}

/// How long a download's connection may take to open. Longer silences,
/// before and during the transfer, are the stall limit's (`fetch`).
const CONNECT_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The client model downloads go through.
pub fn download_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(policy())
        .connect_timeout(CONNECT_LIMIT)
        .build()
        .expect("a client with these settings always builds")
}

/// The refusal behind a request's error, if a hop was refused.
pub fn refusal(error: &reqwest::Error) -> Option<Refused> {
    let mut source = std::error::Error::source(error);
    while let Some(inner) = source {
        if let Some(refused) = inner.downcast_ref::<Refused>() {
            return Some(*refused);
        }
        source = inner.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(list: &[&str]) -> Vec<Url> {
        list.iter().map(|u| Url::parse(u).unwrap()).collect()
    }

    #[test]
    fn hops_are_few_encrypted_and_carry_no_credentials() {
        let start = urls(&["https://models.example/a.gguf"]);
        let next = |u: &str| Url::parse(u).unwrap();
        assert_eq!(check(&start, &next("https://cdn.example/a")), Ok(()));
        assert_eq!(
            check(&start, &next("http://cdn.example/a")),
            Err(Refused::Unencrypted)
        );
        // From an encrypted address, even this computer's plain one is a
        // step down.
        assert_eq!(
            check(&start, &next("http://127.0.0.1/a")),
            Err(Refused::Unencrypted)
        );
        assert_eq!(
            check(&start, &next("https://user:secret@cdn.example/a")),
            Err(Refused::Credentials)
        );
        assert_eq!(
            check(&start, &next("https://user@cdn.example/a")),
            Err(Refused::Credentials)
        );
        assert_eq!(
            check(&start, &next("ftp://cdn.example/a")),
            Err(Refused::Unencrypted)
        );
        // The address itself and every hop already followed.
        let full = urls(&["https://a.example/"; MAX_REDIRECTS + 1]);
        assert_eq!(
            check(&full, &next("https://b.example/")),
            Err(Refused::TooMany)
        );
        assert_eq!(check(&full[1..], &next("https://b.example/")), Ok(()));
    }

    #[test]
    fn a_local_mirror_stays_local() {
        let start = urls(&["http://127.0.0.1:8080/a.gguf"]);
        let next = |u: &str| Url::parse(u).unwrap();
        assert_eq!(check(&start, &next("http://localhost:9/a")), Ok(()));
        assert_eq!(check(&start, &next("http://[::1]:9/a")), Ok(()));
        assert_eq!(check(&start, &next("https://cdn.example/a")), Ok(()));
        assert_eq!(
            check(&start, &next("http://cdn.example/a")),
            Err(Refused::Unencrypted)
        );
        assert_eq!(
            check(
                &urls(&["http://cdn.example/a"]),
                &next("http://127.0.0.1/a")
            ),
            Err(Refused::Unencrypted)
        );
    }
}
