// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! User, PID, network and IPC namespaces, where the kernel lets an
//! unprivileged process have them. With the network off, the seccomp filter
//! and Landlock already refuse sockets, and the filter refuses System V
//! IPC and message queues, so a kernel that forbids unprivileged namespaces
//! still gets a sandbox.
//!
//! - User: maps the engine's own user and group to themselves, so files the
//!   command writes belong to the person as usual. The kernel counts the
//!   processes of each user namespace apart, so a process limit set inside
//!   it counts the command's own and nothing else the person runs.
//! - PID: the command is the first process of its own namespace
//!   ([`first_process`]). It can name, and so signal, only what it started;
//!   when it ends, the kernel kills whatever it left behind.
//! - Network: only a loopback device that is down.
//! - IPC: no System V object or message queue of the person's.
//!
//! A mount namespace is not used: Landlock already decides every path, and
//! a private mount table would need setup that runs as root inside the
//! namespace.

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
        let mut flags = libc::CLONE_NEWUSER | libc::CLONE_NEWPID | libc::CLONE_NEWIPC;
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

    /// In the child: enter the namespaces and map the user and group. The
    /// PID namespace takes effect for the next process: [`first_process`].
    pub fn enter(&self) -> io::Result<()> {
        crate::unix::check(unsafe { libc::unshare(self.flags) })?;
        write(c"/proc/self/setgroups", b"deny")?;
        write(c"/proc/self/uid_map", &self.uid_map)?;
        write(c"/proc/self/gid_map", &self.gid_map)
    }
}

/// In the child, after [`Plan::enter`]: start the process that becomes the
/// command, the first of the new PID namespace, and return in it. The
/// caller's process stays outside that namespace and never returns: it
/// lets go of everything it holds, waits, and ends as the command ended,
/// so the engine sees one child as before.
///
/// A raw `clone`, not the C library's `fork`: this already runs in a
/// forked child, where only plain system calls are safe.
pub fn first_process() -> io::Result<()> {
    let flags = libc::SIGCHLD as libc::c_ulong;
    let pid = unsafe { libc::syscall(libc::SYS_clone, flags, 0usize, 0usize, 0usize, 0usize) };
    match pid {
        0 => Ok(()),
        pid if pid < 0 => Err(io::Error::last_os_error()),
        pid => stand_by(pid as libc::pid_t),
    }
}

/// The process left outside the PID namespace. It closes every descriptor
/// first: it never execs, so until it did, the engine's spawn would wait on
/// it and the command's pipes would stay open. Then it waits for the
/// command and ends the same way, by the same exit code or the same signal.
fn stand_by(command: libc::pid_t) -> ! {
    unsafe {
        if libc::syscall(libc::SYS_close_range, 0u32, u32::MAX, 0u32) != 0 {
            for fd in 0..open_files() {
                libc::close(fd);
            }
        }
        let mut status = 0;
        loop {
            let rc = libc::waitpid(command, &mut status, 0);
            if rc == command {
                break;
            }
            if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                libc::_exit(127);
            }
        }
        if libc::WIFSIGNALED(status) {
            let signal = libc::WTERMSIG(status);
            // The command's own core file, if any, is enough.
            let none = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            libc::setrlimit(libc::RLIMIT_CORE, &none);
            libc::signal(signal, libc::SIG_DFL);
            let mut all: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut all);
            libc::sigprocmask(libc::SIG_SETMASK, &all, std::ptr::null_mut());
            libc::kill(libc::getpid(), signal);
            libc::_exit(128 + signal);
        }
        libc::_exit(libc::WEXITSTATUS(status))
    }
}

/// The soft limit on open descriptors, bounded, for closing them one by one
/// where `close_range` is missing.
fn open_files() -> libc::c_int {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    match unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } {
        0 => limit.rlim_cur.min(1 << 16) as libc::c_int,
        _ => 1 << 16,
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
            // The fork that `first_process` makes needs nothing more than
            // the namespaces themselves.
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
