// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The names secrets are kept under. These are what an install already
//! has in its key store: changing one loses that secret, so a test pins
//! every one.

/// A connection's pasted token.
pub fn connection_token(id: &str) -> String {
    format!("{id}:token")
}

/// A connection's sign-in: its tokens, refreshed as they end.
pub fn connection_sign_in(id: &str) -> String {
    format!("{id}:sign-in")
}

/// A remote model provider's key.
pub fn provider_key(id: &str) -> String {
    format!("provider:{id}")
}

/// A remote host's key, for the Capsule `capsule_id`.
pub fn host_key(capsule_id: &str, host: &str) -> String {
    format!("capsule/{capsule_id}/host:{host}")
}

/// The key the Capsule `capsule_id`'s backups are sealed with: its number
/// (4 bytes, big-endian) and then the key.
pub fn backup_key(capsule_id: &str) -> String {
    format!("capsule/{capsule_id}/backup-key")
}

/// What a second put under a taken name is refused with.
pub(crate) fn already_kept(name: &str) -> String {
    format!("{name} is already kept")
}
