// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a provider's settings must be: its id, its address, and the
//! errors that refuse a change. An error names the field and the rule it
//! broke, and never what was typed, so a key or an address with a
//! sign-in in it is never repeated back.

use isonomic_proto::{ErrorCode, WireError};

/// A provider's address is refused: what the rule is.
pub(crate) const URL_RULE: &str =
    "must start with https://, or http:// for this computer's own address, \
     with no sign-in or query in it";

/// A change refused because `field` broke `rule`: only the two are named.
pub(crate) fn invalid(field: &'static str, rule: &'static str) -> WireError {
    let code = match field {
        "name" => ErrorCode::BadRequest,
        _ => ErrorCode::ProviderRefused,
    };
    WireError::new(code, format!("{field} {rule}"))
}

/// Lowercase letters, digits and dashes, from the catalogue key or the
/// name; never empty, never with a slash.
pub(crate) fn slug(text: &str) -> String {
    slug_of(text, ID_LENGTH)
}

/// The id of the `n`th provider under one name: the slug, cut so that the
/// number fits and the whole is still a slug.
pub(crate) fn numbered(base: &str, n: usize) -> String {
    let number = format!("-{n}");
    let stem = slug_of(base, ID_LENGTH.saturating_sub(number.len()));
    format!("{stem}{number}")
}

/// The most characters an id has.
const ID_LENGTH: usize = 48;

fn slug_of(text: &str, length: usize) -> String {
    let mut slug = String::new();
    for c in text.trim().chars().take(length) {
        match c {
            c if c.is_ascii_alphanumeric() => slug.push(c.to_ascii_lowercase()),
            _ if !slug.ends_with('-') && !slug.is_empty() => slug.push('-'),
            _ => {}
        }
    }
    match slug.trim_end_matches('-') {
        "" => "provider".to_string(),
        slug => slug.to_string(),
    }
}

/// The address as the engine will call it: `https`, or `http` to this
/// computer alone; no sign-in in the address, no query.
pub(crate) fn address(url: &str) -> Result<String, WireError> {
    let bad = || invalid("url", URL_RULE);
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| bad())?;
    let host = parsed.host_str().ok_or_else(bad)?;
    let local = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    let allowed = match parsed.scheme() {
        "https" => true,
        "http" => local,
        _ => false,
    };
    let plain = parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none();
    match allowed && plain {
        true => Ok(parsed.as_str().trim_end_matches('/').to_string()),
        false => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_this_computer_is_an_address() {
        assert_eq!(
            address("https://models.example.com/v1/").unwrap(),
            "https://models.example.com/v1"
        );
        assert!(address("http://127.0.0.1:8080/v1").is_ok());
        assert!(address("http://localhost:1234").is_ok());
        for bad in [
            "http://models.example.com/v1",
            "https://user:pass@models.example.com",
            "https://models.example.com/v1?key=1",
            "file:///etc/passwd",
            "models.example.com",
            "",
        ] {
            let error = address(bad).unwrap_err();
            assert_eq!(error.code, ErrorCode::ProviderRefused, "{bad}");
            // Only the field and the rule: nothing that was typed.
            assert_eq!(error.message, format!("url {URL_RULE}"), "{bad}");
        }
    }

    #[test]
    fn an_id_is_a_slug_and_never_has_a_slash() {
        assert_eq!(slug("Example Models"), "example-models");
        assert_eq!(slug("a/b//c"), "a-b-c");
        assert_eq!(slug(" -- "), "provider");
    }

    #[test]
    fn a_numbered_id_is_still_a_slug_however_long_the_name() {
        for length in [1, 46, 47, 48, 60] {
            let base = slug(&"a".repeat(length));
            for n in [2, 10, 100] {
                let id = numbered(&base, n);
                assert_eq!(slug(&id), id, "{length} {n}");
                assert!(id.ends_with(&format!("-{n}")), "{id}");
            }
        }
        assert_eq!(numbered("example", 2), "example-2");
        assert_eq!(
            numbered(&slug(&format!("{}-b", "a".repeat(45))), 2).len(),
            47
        );
    }
}
