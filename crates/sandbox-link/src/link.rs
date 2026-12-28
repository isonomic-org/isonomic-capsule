// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where the backends come from: the sandbox library, linked into every
//! build as a crate pinned to a commit. [`platform`] gives this OS's
//! backend, or why there is none. Nothing ever runs outside a sandbox
//! because one is missing.

use std::sync::Arc;

use crate::contract::{Sandbox, SandboxError};
use crate::host::SandboxHost;
use crate::process::ProcessTier;

/// Whether this build links the sandbox library. Every build does.
pub const LINKED: bool = true;

/// What the linked library offers on this OS.
pub struct Linked {
    /// The backend for one-off commands.
    pub sandbox: Arc<dyn Sandbox>,
    /// The host for long-lived sandboxes, when the library has one here.
    pub host: Option<Arc<dyn SandboxHost>>,
}

/// This OS's backend for one-off commands and its host for long-lived
/// sandboxes, from the linked library, or why there are none. The backend
/// is the library's process tier. Long-lived sandboxes are the library's
/// VM tier, which needs images this engine does not ship yet, so no host
/// is offered. On Linux this probes the kernel and forks once: call it on
/// a blocking thread.
pub fn platform() -> Result<Linked, SandboxError> {
    Ok(Linked {
        sandbox: Arc::new(ProcessTier::platform()?),
        host: None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_build_links_the_library() {
        const { assert!(super::LINKED) };
        // Either a backend, or why this machine has none: never a build
        // without the library.
        if let Err(e) = super::platform() {
            assert!(!e.to_string().contains("does not link"), "{e}");
        }
    }
}
