// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A device's client for the account's Cloud Vault.
//!
//! Vault keeps the engine's encrypted packs and heads and never opens them.
//! This crate speaks its wire format from the device's side: it signs each
//! request, opens the account with this computer's key log, and makes the
//! pack and head calls a backup needs. The engine's backup reaches it
//! through `backup`'s `CloudVault`; see `docs/backup.md`.
//!
//! **Vault's format is a draft**, and so is everything here that follows
//! it: a later Vault may refuse what this one sends. The signed request,
//! the key log, the keys and the backup root are the identity library's
//! (`id_core`, `id_backup`); the rows and checkpoint of a Capsule's heads
//! stay Vault's own until the library's streams take a 32-byte name.
//!
//! - [`codec`]: the one encoding; [`log`]: the library's values in it.
//! - [`keys`]: digests and the finder; [`opening`]: the root's public
//!   parts, and what is sealed to it.
//! - [`wire`]: requests, arguments, replies, failures.
//! - [`transport`]: how a request reaches Vault ([`Http`]).
//! - [`Account`]: the calls, checked.

pub mod account;
pub mod codec;
mod error;
pub mod keys;
pub mod log;
pub mod opening;
mod session;
pub mod transport;
pub mod wire;

pub use account::{Account, Capsule, Finders, Heads, Me, Way};
pub use error::Error;
pub use opening::{capsule_id, Opening};
pub use transport::{Endpoint, Http};
