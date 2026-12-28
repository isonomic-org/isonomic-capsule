// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Saving a Capsule somewhere else and getting it back on another computer.
//!
//! **The format is a draft** ([`DRAFT`]): a later build may refuse what this
//! one wrote. Everything that decides it is in [`key`], [`pack`] and
//! [`index`]; the rest works on their types. The engine reaches it through
//! the `backup` crate. See `docs/archive.md`.
//!
//! - [`save`] reads a stopped Capsule, cuts its files into pieces, seals
//!   the pieces the last snapshot does not have into packs, and sends the
//!   packs, then the list of files, then the head.
//! - [`fetch`] brings a snapshot into `restore/` in the new computer's
//!   Capsule. It can be cut short and run again.
//! - [`apply`] puts what was fetched in place while the engine is stopped.
//!   What was there is set aside, never deleted.
//! - A [`Destination`] stores packs and heads and can read neither.
//!   [`Folder`] is one.
//!
//! No identity key, app token or saved sign-in is in a snapshot. The
//! computer it is restored on keeps its own Isonomic ID.

mod apply;
mod contents;
mod destination;
mod error;
mod fetch;
mod folder;
pub mod index;
pub mod key;
pub mod pack;
mod quiet;
mod registry_file;
mod save;
mod watch;

pub use apply::{apply, Applied};
pub use destination::{Destination, Found, Freshness, Head, Refused};
pub use error::Error;
pub use fetch::{discard, fetch, fetch_watched, fresh, waiting, Fetched};
pub use folder::Folder;
pub use key::ArchiveKey;
pub use pack::PackId;
pub use quiet::Quiet;
pub use save::{save, save_watched, sealed_by, Saved};
pub use watch::{Unwatched, Watch};

/// The draft's number, in every pack and every list. A number is never
/// used for two formats once a person has a backup; until then this stays
/// 0 and says nothing.
pub const DRAFT: u16 = 0;

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
