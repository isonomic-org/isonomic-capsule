// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which addresses a sign-in may use when a server names them: the
//! resource metadata named in a refusal, the sign-in server the metadata
//! names, and that server's sign-in page, token and registration
//! endpoints. The person chose the tool server's own address; every other
//! one comes from a server, so it is checked before the engine sends
//! anything there or opens it in the browser:
//!
//! - `https` only. Plain `http` only to this computer (a loopback address
//!   or a `localhost` name), and only when the tool server itself is on
//!   this computer, as a local proxy or a test server is.
//! - No user name or password in the address.
//! - Not this computer, the local network or no address at all: loopback,
//!   private (10/8, 172.16/12, 192.168/16, 100.64/10), link-local
//!   (169.254/16, fe80::/10), unique-local (fc00::/7), unspecified,
//!   broadcast and multicast IP literals, an IPv4 address inside an IPv6
//!   one, and `localhost` names are refused. Two exceptions: the tool
//!   server's own host (the person chose it), and loopback when the tool
//!   server is itself on loopback.
//!
//! The check is on the address as written: names other than `localhost`
//! are not looked up here, so a public name that resolves to a local
//! address is not caught by it. Redirects are never followed (see
//! [`crate::http::client`]), so an answer cannot send a request elsewhere.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use reqwest::Url;

/// Why `address` may not be used, for the person: `None` when it may.
/// `own` is the tool server's address, as the person gave it.
pub(crate) fn refused(address: &str, own: &str) -> Option<String> {
    let Ok(url) = Url::parse(address) else {
        return Some("an address that is not valid".into());
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Some("an address with a name or password in it".into());
    }
    let own = Url::parse(own).ok();
    let own_host = own.as_ref().and_then(|u| u.host_str()).map(lower);
    let own_on_loopback = own
        .as_ref()
        .is_some_and(|u| u.host_str().is_some_and(on_loopback));
    let Some(host) = url.host_str().map(lower) else {
        return Some("an address with no host".into());
    };
    let to_loopback = on_loopback(&host);
    match url.scheme() {
        "https" => {}
        "http" if to_loopback && own_on_loopback => {}
        _ => return Some("an address that does not start with https://".into()),
    }
    let local = local_name(&host) || ip_of(&host).is_some_and(|ip| !public(ip));
    let allowed = own_host.as_deref() == Some(host.as_str()) || (to_loopback && own_on_loopback);
    (local && !allowed).then(|| "an address on this computer or the local network".into())
}

fn lower(host: &str) -> String {
    host.to_ascii_lowercase()
}

/// The IP address `host` is written as, if it is one (IPv6 in brackets).
fn ip_of(host: &str) -> Option<IpAddr> {
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse().ok()
}

/// `localhost` and the names under it.
fn local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    host == "localhost" || host.ends_with(".localhost")
}

fn on_loopback(host: &str) -> bool {
    let host = lower(host);
    local_name(&host) || ip_of(&host).is_some_and(|ip| ip.is_loopback())
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..128).contains(&b)))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4() {
        return public_v4(v4);
    }
    let first = ip.segments()[0];
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80)
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAR: &str = "https://tools.example.com/api";
    const NEAR: &str = "http://127.0.0.1:4000/tools";

    #[test]
    fn a_far_server_may_name_only_public_https_addresses() {
        assert_eq!(refused("https://auth.example.com/x", FAR), None);
        assert_eq!(refused("https://93.184.216.34/token", FAR), None);
        for bad in [
            "http://auth.example.com/x",
            "ftp://auth.example.com/x",
            "https://user:pw@auth.example.com/x",
            "https://user@auth.example.com/x",
            "https://127.0.0.1/x",
            "https://127.9.9.9/x",
            "https://localhost/x",
            "https://LocalHost./x",
            "https://auth.localhost/x",
            "https://10.1.2.3/x",
            "https://172.16.0.1/x",
            "https://192.168.1.1/x",
            "https://100.64.0.1/x",
            "https://169.254.169.254/latest",
            "https://0.0.0.0/x",
            "https://255.255.255.255/x",
            "https://224.0.0.1/x",
            "https://[::1]/x",
            "https://[::]/x",
            "https://[fe80::1]/x",
            "https://[fd00::1]/x",
            "https://[::ffff:10.0.0.1]/x",
            "https://[::ffff:127.0.0.1]/x",
            "not an address",
        ] {
            assert!(refused(bad, FAR).is_some(), "{bad}");
        }
    }

    #[test]
    fn a_server_on_this_computer_may_name_this_computer() {
        assert_eq!(refused("http://127.0.0.1:4000/auth", NEAR), None);
        assert_eq!(refused("http://localhost:5000/auth", NEAR), None);
        assert_eq!(refused("https://[::1]:5000/auth", NEAR), None);
        // But not the local network, plain http elsewhere, or a password.
        assert!(refused("https://192.168.1.1/x", NEAR).is_some());
        assert!(refused("http://auth.example.com/x", NEAR).is_some());
        assert!(refused("http://u:p@127.0.0.1:4000/x", NEAR).is_some());
    }

    #[test]
    fn a_server_on_the_local_network_may_name_its_own_host() {
        let own = "https://10.0.0.5/tools";
        assert_eq!(refused("https://10.0.0.5/auth/token", own), None);
        assert!(refused("https://10.0.0.6/auth/token", own).is_some());
        assert!(refused("http://10.0.0.5/auth/token", own).is_some());
        assert!(refused("https://127.0.0.1/auth/token", own).is_some());
    }
}
