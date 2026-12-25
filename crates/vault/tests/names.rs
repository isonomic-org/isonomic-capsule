// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The names an install already keeps its secrets under. A change here
//! means an existing install can no longer read what it kept.

use vault::{names, Keychain};

#[test]
fn the_connections_keychain_is_unchanged() {
    assert_eq!(Keychain::CONNECTIONS.service(), "com.isonomic.connections");
    assert_eq!(Keychain::CONNECTIONS.account("c1:token"), "c1:token");
}

#[test]
fn the_identity_keychain_is_unchanged() {
    assert_eq!(Keychain::IDENTITY.service(), "isonomic-id");
    assert_eq!(
        Keychain::IDENTITY.account("capsule/abc/person/recovery-seed"),
        "isonomic-id:capsule/abc/person/recovery-seed"
    );
}

#[test]
fn secret_names_are_unchanged() {
    assert_eq!(names::connection_token("c1"), "c1:token");
    assert_eq!(names::connection_sign_in("c1"), "c1:sign-in");
    assert_eq!(names::provider_key("p1"), "provider:p1");
    assert_eq!(names::host_key("abc", "h1"), "capsule/abc/host:h1");
    assert_eq!(names::backup_key("abc"), "capsule/abc/backup-key");
}
