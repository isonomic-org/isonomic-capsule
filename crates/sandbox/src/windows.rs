// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Windows backend: not built yet. Every spawn is refused, so nothing
//! runs unsandboxed.
//!
//! TODO(windows): the design, for when it is built:
//! - An AppContainer profile per agent workspace
//!   (`CreateAppContainerProfile`), its SID granted access to each write
//!   path and read access to each read path through the paths' ACLs, and
//!   the grants removed when the run ends.
//! - Network off: no capabilities in the container's
//!   `SECURITY_CAPABILITIES`; on: `internetClient` only.
//! - `CreateProcessW` with `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`,
//!   `CREATE_SUSPENDED`, and an environment block built from the policy's
//!   `ChildEnv` alone.
//! - A Job Object assigned before the thread resumes:
//!   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `JOB_OBJECT_LIMIT_PROCESS_MEMORY`,
//!   `JOB_OBJECT_LIMIT_JOB_TIME`, `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`;
//!   `TerminateJobObject` is the kill.
//! - The pipes as overlapped handles, so `Sandboxed::output` reads them as
//!   on Unix.

use crate::policy::{Command, Policy};
use crate::{Sandbox, SandboxError, Sandboxed};

/// Refuses every spawn until the AppContainer backend exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowsSandbox;

impl Sandbox for WindowsSandbox {
    fn name(&self) -> &'static str {
        "windows-unavailable"
    }

    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Sandboxed, SandboxError> {
        // TODO(windows): AppContainer and Job Object, as above.
        policy.resolve(command)?;
        Err(SandboxError::Unavailable(
            "the Windows sandbox is not built yet".into(),
        ))
    }
}
