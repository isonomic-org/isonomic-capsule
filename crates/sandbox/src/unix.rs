// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What every Unix backend does in the child between fork and exec, and the
//! spawn around it. Code that runs in the child makes plain system calls
//! only: no allocation, no locks.

use std::io;
use std::process::Stdio;

use crate::policy::{Limits, Policy, Resolved};

#[cfg(all(target_os = "linux", target_env = "gnu"))]
type Resource = libc::__rlimit_resource_t;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
type Resource = libc::c_int;

/// What `Limits::memory_bytes` bounds. Linux counts private writable
/// memory under the data limit, so a runtime that reserves far more
/// address space than it uses still starts; elsewhere the data limit
/// covers little, so the address space is bounded.
#[cfg(target_os = "linux")]
const MEMORY: Resource = libc::RLIMIT_DATA as Resource;
#[cfg(not(target_os = "linux"))]
const MEMORY: Resource = libc::RLIMIT_AS as Resource;

/// The limits as `setrlimit` pairs, built before the fork.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Rlimits {
    pairs: [(Resource, u64); 5],
    len: usize,
}

impl Rlimits {
    /// `standing_by` is how many of the backend's own processes are counted
    /// with the command's; the process limit is raised by as many, so the
    /// command gets the number the policy names.
    pub(crate) fn new(limits: &Limits, standing_by: u64) -> Self {
        let processes = limits.processes.map(|n| n.saturating_add(standing_by));
        let mut out = Self::default();
        let wanted = [
            (libc::RLIMIT_CPU as Resource, limits.cpu_seconds),
            (MEMORY, limits.memory_bytes),
            (libc::RLIMIT_FSIZE as Resource, limits.file_bytes),
            (libc::RLIMIT_NOFILE as Resource, limits.open_files),
            (libc::RLIMIT_NPROC as Resource, processes),
        ];
        for (resource, value) in wanted {
            if let Some(value) = value {
                out.pairs[out.len] = (resource, value);
                out.len += 1;
            }
        }
        out
    }

    /// In the child: apply each limit, soft and hard alike, so the command
    /// cannot raise it again. A limit above the engine's own hard limit is
    /// lowered to it: only a privileged process may raise that.
    pub(crate) fn apply(&self) -> io::Result<()> {
        for &(resource, value) in &self.pairs[..self.len] {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            check(unsafe { libc::getrlimit(resource, &mut limit) })?;
            let value = (value as libc::rlim_t).min(limit.rlim_max);
            limit.rlim_cur = value;
            limit.rlim_max = value;
            check(unsafe { libc::setrlimit(resource, &limit) })?;
        }
        Ok(())
    }
}

/// Kill every process in `group`.
pub(crate) fn kill_group(group: u32) {
    if let Ok(group) = libc::pid_t::try_from(group) {
        if group > 1 {
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

pub(crate) fn check(rc: libc::c_int) -> io::Result<()> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The spawn shared by the Unix backends: `program`, named `arg0` to
/// itself when given, with `args` in the resolved working directory, the
/// policy's environment only, stdin closed, stdout and stderr piped, and
/// `confine` run in the child before exec.
pub(crate) fn spawn<F>(
    program: &std::path::Path,
    arg0: Option<&std::ffi::OsStr>,
    args: &[std::ffi::OsString],
    resolved: &Resolved,
    policy: &Policy,
    confine: F,
) -> io::Result<crate::Sandboxed>
where
    F: FnMut() -> io::Result<()> + Send + Sync + 'static,
{
    let mut command = tokio::process::Command::new(program);
    if let Some(arg0) = arg0 {
        command.arg0(arg0);
    }
    command
        .args(args)
        .current_dir(&resolved.cwd)
        .env_clear()
        .envs(policy.env.vars())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        // Lead a new process group, so one signal ends the command and
        // everything it starts.
        .process_group(0);
    // SAFETY: `confine` makes system calls only, on memory built before
    // the fork.
    unsafe { command.pre_exec(confine) };
    let child = command.spawn()?;
    let group = child.id();
    Ok(crate::Sandboxed::new(child, group))
}
