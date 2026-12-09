// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a remote server's address may be.

fn host_of(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()?
        .host_str()
        .map(|h| h.to_ascii_lowercase())
}

/// Plain HTTP only to this computer (the tests' servers, a local proxy).
pub(crate) fn is_loopback_url(url: &str) -> bool {
    url.starts_with("http://")
        && matches!(
            host_of(url).as_deref(),
            Some("127.0.0.1") | Some("localhost")
        )
}
