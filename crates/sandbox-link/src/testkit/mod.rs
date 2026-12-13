// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Stand-ins for tests (feature `testkit`). Neither isolates anything, and
//! the engine never links them: [`PlainProcess`] runs a command as a plain
//! process in its own group, so the engine's side of a run (workspaces,
//! caps, deadlines, the run log) is tested without the sandbox library;
//! [`ScriptedHost`] is a sandbox host whose sandboxes end when a test says.

mod host;
#[cfg(unix)]
mod process;

pub use host::ScriptedHost;
#[cfg(unix)]
pub use process::PlainProcess;
