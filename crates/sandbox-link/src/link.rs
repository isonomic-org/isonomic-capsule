// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where the backends come from: the sandbox library, linked into the
//! engine as a crate pinned to a commit. It is not published yet, so no
//! build links it, and [`platform`] reports that no backend is here. The
//! engine then offers no way to run anything: nothing ever runs outside a
//! sandbox because the library is missing.

use std::sync::Arc;

use crate::contract::{Sandbox, SandboxError};
use crate::host::SandboxHost;

/// Whether this build links the sandbox library. False until it is
/// published and pinned.
pub const LINKED: bool = false;

/// What the linked library offers on this OS.
pub struct Linked {
    /// The backend for one-off commands.
    pub sandbox: Arc<dyn Sandbox>,
    /// The host for long-lived sandboxes, when the library has one here.
    pub host: Option<Arc<dyn SandboxHost>>,
}

/// This OS's backend for one-off commands and its host for long-lived
/// sandboxes, from the linked library, or why there are none.
pub fn platform() -> Result<Linked, SandboxError> {
    let why = if cfg!(feature = "sandbox-host") {
        "this build asks for the sandbox library, but it is not published yet, so none is linked"
    } else {
        "this build does not link the sandbox library"
    };
    Err(SandboxError::Unavailable(why.into()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn without_the_library_there_is_no_backend() {
        const { assert!(!super::LINKED) };
        let Err(e) = super::platform() else {
            panic!("a backend without the library");
        };
        assert!(e.to_string().contains("sandbox library"), "{e}");
    }
}
