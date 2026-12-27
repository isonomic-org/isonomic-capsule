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
//! it: a later Vault may refuse what this one sends. The parts that come
//! from the identity library once it has them (the signed request, the key
//! log, the stream and checkpoint) are each in one module.
//!
//! - [`codec`]: the one encoding.
//! - [`keys`], [`seal`], [`log`], [`identity`]: digests, signatures,
//!   sealing, the key log and the keys that reach an account.
//! - [`wire`]: requests, arguments, replies, failures.
//! - [`transport`]: how a request reaches Vault ([`Http`]).
//! - [`Account`]: the calls, checked.

pub mod account;
pub mod codec;
mod error;
pub mod identity;
pub mod keys;
pub mod log;
pub mod seal;
mod session;
pub mod transport;
pub mod wire;

pub use account::{Account, Capsule, Heads, Seeds};
pub use error::Error;
pub use identity::{capsule_id, Computer, Opening};
pub use transport::{Endpoint, Http};
