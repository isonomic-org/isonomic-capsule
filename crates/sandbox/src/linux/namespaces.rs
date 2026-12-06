// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! User, network and IPC namespaces, where the kernel lets an unprivileged
//! process have them. They are a second wall, not the first: with the
//! network off, the seccomp filter and Landlock already refuse sockets, so
//! a kernel that forbids unprivileged namespaces still gets a sandbox.
//!
//! A new user namespace maps the engine's own user and group to themselves,
//! so files the command writes belong to the person as usual. A new network
//! namespace has only a loopback device that is down. A mount namespace is
//! not used: Landlock already decides every path, and a private mount
//! table would need setup that runs as root inside the namespace.

use std::ffi::CStr;
use std::io;

use crate::policy::Network;

/// What the child does, prepared before the fork.
#[derive(Debug, Clone)]
pub struct Plan {
    flags: libc::c_int,
    uid_map: Vec<u8>,
    gid_map: Vec<u8>,
}

impl Plan {
    pub fn new(network: Network) -> Self {
        let mut flags = libc::CLONE_NEWUSER | libc::CLONE_NEWIPC;
        if network == Network::Off {
            flags |= libc::CLONE_NEWNET;
        }
        let uid = unsafe { libc::getuid() };
        let gid = unsafe { libc::getgid() };
        Self {
            flags,
            uid_map: format!("{uid} {uid} 1\n").into_bytes(),
            gid_map: format!("{gid} {gid} 1\n").into_bytes(),
        }
    }

    /// In the child: enter the namespaces and map the user and group.
    pub fn enter(&self) -> io::Result<()> {
        crate::unix::check(unsafe { libc::unshare(self.flags) })?;
        write(c"/proc/self/setgroups", b"deny")?;
        write(c"/proc/self/uid_map", &self.uid_map)?;
        write(c"/proc/self/gid_map", &self.gid_map)
    }
}

pub(super) fn write(path: &CStr, data: &[u8]) -> io::Result<()> {
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    crate::unix::check(fd)?;
    let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
    let error = io::Error::last_os_error();
    unsafe { libc::close(fd) };
    match usize::try_from(n) {
        Ok(n) if n == data.len() => Ok(()),
        _ => Err(error),
    }
}

/// Whether this kernel and its security modules let the engine enter every
/// namespace the plan needs. Tried in a forked child that does nothing else
/// and exits, so the engine itself is never changed.
pub fn usable() -> bool {
    let plan = Plan::new(Network::Off);
    // SAFETY: the child makes system calls only, on memory built before
    // the fork, and leaves with `_exit`.
    let pid = unsafe { libc::fork() };
    match pid {
        0 => {
            let code = match plan.enter() {
                Ok(()) => 0,
                Err(_) => 1,
            };
            unsafe { libc::_exit(code) }
        }
        pid if pid > 0 => {
            let mut status = 0;
            let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
            rc == pid && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
        }
        _ => false,
    }
}
