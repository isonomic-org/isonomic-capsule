// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bundled binaries (architecture spec, section 11).
//!
//! Everything the engine runs ships inside the app, pinned and verified:
//!
//! - `manifest`: the pinned downloads and the rules a manifest must satisfy.
//! - `install`: download, verify the SHA-256, and check the architecture of
//!   every artifact, including ones already installed.
//! - `place`: put a verified download in place: a directory tree, one
//!   program, or one program built from verified source.
//! - `macho`: read which architectures a Mach-O file contains.
//! - `bundle`: find a bundled binary at run time.
//! - `usage`: the texts for the system's own folder prompts.
//!
//! Binaries are never committed. A download that does not match its pin, a
//! pin that is missing, and a binary built for the wrong architecture all
//! stop the build: nothing fails open.

pub mod bundle;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing;
pub mod install;
#[cfg(test)]
mod licence_tests;
pub mod macho;
pub mod manifest;
#[cfg(test)]
mod minimum_tests;
pub mod minos;
pub mod notices;
pub mod place;
mod unpack;
pub mod usage;

pub use bundle::{host_triple, BinaryStatus, Bundle};
pub use install::{install_one, Downloader, InstallError, Outcome};
pub use manifest::{Manifest, ManifestError, Sidecar, Target, APPLE_SLICES, UNIVERSAL_TRIPLE};
