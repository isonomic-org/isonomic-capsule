// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Landlock: the kernel's unprivileged access control. The ruleset is built
//! in the engine, before the fork; the child only enforces it on itself.
//!
//! Handled: every file right the kernel knows (up to ABI 5), TCP bind and
//! connect when the network is off (ABI 4), and the abstract Unix socket
//! and signal scopes (ABI 6), so the command cannot reach the engine's
//! processes by either. Below ABI 6 (kernels before 6.12) there are no
//! scopes, none are asked for, and [`scopes_signals`] says so: only a PID
//! namespace then keeps the command from signalling any process of the
//! same user, and abstract sockets are out of reach only because the
//! command may open no socket and, in its own network namespace, sees
//! none of the engine's.
//!
//! `/proc` is not a read path; the child adds a rule for its own
//! `/proc/<pid>` ([`allow_own_proc`]) before it enforces the ruleset.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::policy::{Network, Resolved};
use crate::SandboxError;

const EXECUTE: u64 = 1 << 0;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
/// ABI 1 handles bits 0 to 12: execute to make-symlink.
const ABI1_FS: u64 = (1 << 13) - 1;
const REFER: u64 = 1 << 13;
const TRUNCATE: u64 = 1 << 14;
const IOCTL_DEV: u64 = 1 << 15;

const NET_BIND_TCP: u64 = 1 << 0;
const NET_CONNECT_TCP: u64 = 1 << 1;

const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

const CREATE_RULESET_VERSION: u32 = 1 << 0;
const RULE_PATH_BENEATH: libc::c_int = 1;

#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct PathBeneath {
    allowed_access: u64,
    parent_fd: i32,
}

/// The Landlock ABI this kernel speaks; 0 when Landlock is off.
pub fn abi() -> u32 {
    let rc = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            CREATE_RULESET_VERSION,
        )
    };
    u32::try_from(rc).unwrap_or(0)
}

/// The first ABI with the signal and abstract Unix socket scopes (Linux
/// 6.12).
pub const SCOPES_ABI: u32 = 6;

/// Whether the ruleset at `abi` keeps the command from signalling
/// processes outside its sandbox.
pub fn scopes_signals(abi: u32) -> bool {
    abi >= SCOPES_ABI
}

/// The scopes the ruleset asks for at `abi`: none below
/// [`SCOPES_ABI`], where the kernel would refuse the field.
pub fn scoped(abi: u32) -> u64 {
    match scopes_signals(abi) {
        true => SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL,
        false => 0,
    }
}

/// The network rights handled at `abi`: TCP bind and connect from ABI 4,
/// when the network is off.
pub fn handled_net(abi: u32, network: Network) -> u64 {
    match (abi >= 4, network) {
        (true, Network::Off) => NET_BIND_TCP | NET_CONNECT_TCP,
        _ => 0,
    }
}

/// How much of the ruleset's attributes the kernel at `abi` reads: each
/// ABI that added a field reads up to it, and no older kernel is handed a
/// field it does not know.
pub fn attr_size(abi: u32) -> usize {
    match abi {
        0..=3 => 8,
        4 | 5 => 16,
        _ => std::mem::size_of::<RulesetAttr>(),
    }
}

/// The file rights handled at `abi`.
pub fn handled_fs(abi: u32) -> u64 {
    let mut bits = ABI1_FS;
    if abi >= 2 {
        bits |= REFER;
    }
    if abi >= 3 {
        bits |= TRUNCATE;
    }
    if abi >= 5 {
        bits |= IOCTL_DEV;
    }
    bits
}

/// Rights granted beneath a read path.
pub fn read_rights(dir: bool) -> u64 {
    match dir {
        true => EXECUTE | READ_FILE | READ_DIR,
        false => EXECUTE | READ_FILE,
    }
}

/// Rights granted beneath a write path: everything handled, or for a single
/// file, what applies to a file.
pub fn write_rights(dir: bool, handled: u64) -> u64 {
    match dir {
        true => handled,
        false => handled & (EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE | IOCTL_DEV),
    }
}

/// A ruleset ready for the child to enforce.
#[derive(Debug)]
pub struct Ruleset {
    fd: OwnedFd,
}

impl Ruleset {
    /// Build the ruleset for `resolved` at `abi`.
    pub fn build(resolved: &Resolved, network: Network, abi: u32) -> Result<Self, SandboxError> {
        if abi == 0 {
            return Err(SandboxError::Unavailable(
                "Landlock is not enabled in this kernel".into(),
            ));
        }
        let fs = handled_fs(abi);
        let attr = RulesetAttr {
            handled_access_fs: fs,
            handled_access_net: handled_net(abi, network),
            scoped: scoped(abi),
        };
        let size = attr_size(abi);
        let rc = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &attr as *const RulesetAttr,
                size,
                0u32,
            )
        };
        if rc < 0 {
            return Err(SandboxError::Unavailable(format!(
                "Landlock ruleset: {}",
                io::Error::last_os_error()
            )));
        }
        // SAFETY: the kernel just returned this descriptor; it is ours.
        let fd = unsafe { OwnedFd::from_raw_fd(rc as RawFd) };
        let ruleset = Self { fd };
        for path in &resolved.read {
            ruleset.allow(path, read_rights)?;
        }
        for path in &resolved.write {
            ruleset.allow(path, |dir| write_rights(dir, fs))?;
        }
        Ok(ruleset)
    }

    fn allow(&self, path: &Path, rights: impl Fn(bool) -> u64) -> Result<(), SandboxError> {
        let dir = path.is_dir();
        let name = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| SandboxError::Policy(format!("{} holds a NUL", path.display())))?;
        let raw = unsafe { libc::open(name.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if raw < 0 {
            let e = io::Error::last_os_error();
            return Err(SandboxError::Policy(format!("{}: {e}", path.display())));
        }
        // SAFETY: just opened, ours to close.
        let parent = unsafe { OwnedFd::from_raw_fd(raw) };
        let rule = PathBeneath {
            allowed_access: rights(dir),
            parent_fd: parent.as_raw_fd(),
        };
        let rc = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                self.fd.as_raw_fd(),
                RULE_PATH_BENEATH,
                &rule as *const PathBeneath,
                0u32,
            )
        };
        if rc < 0 {
            let e = io::Error::last_os_error();
            return Err(SandboxError::Policy(format!("{}: {e}", path.display())));
        }
        Ok(())
    }

    pub fn raw(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

/// In the child, before [`restrict`]: let the command read its own
/// `/proc/<pid>`, which `/proc/self` names once the child has forked. Its
/// pid is the command's after exec too. Processes it starts cannot read
/// theirs.
///
/// The descriptor stays open through exec, on purpose: it keeps the
/// directory's entry cached, so a later lookup finds the inode the rule
/// names and not a fresh one. It is an `O_PATH` descriptor to the
/// command's own directory, so it grants nothing more.
pub fn allow_own_proc(ruleset: RawFd) -> io::Result<()> {
    let fd = unsafe { libc::open(c"/proc/self".as_ptr(), libc::O_PATH | libc::O_DIRECTORY) };
    if fd < 0 {
        let e = io::Error::last_os_error();
        // No procfs here: there is nothing to allow.
        return match e.raw_os_error() {
            Some(libc::ENOENT) => Ok(()),
            _ => Err(e),
        };
    }
    let rule = PathBeneath {
        allowed_access: read_rights(true),
        parent_fd: fd,
    };
    let rc = unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset,
            RULE_PATH_BENEATH,
            &rule as *const PathBeneath,
            0u32,
        )
    };
    if rc < 0 {
        let e = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    Ok(())
}

/// In the child: give up new privileges and enforce the ruleset on itself.
pub fn restrict(ruleset: RawFd) -> io::Result<()> {
    crate::unix::check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) })?;
    let rc = unsafe { libc::syscall(libc::SYS_landlock_restrict_self, ruleset, 0u32) };
    match rc < 0 {
        true => Err(io::Error::last_os_error()),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rights_grow_with_the_abi_and_fit_files() {
        assert_eq!(handled_fs(1), ABI1_FS);
        assert_eq!(handled_fs(2) & REFER, REFER);
        assert_eq!(handled_fs(4) & IOCTL_DEV, 0);
        assert_eq!(handled_fs(6) & IOCTL_DEV, IOCTL_DEV);
        assert_eq!(read_rights(false) & READ_DIR, 0);
        let file = write_rights(false, handled_fs(6));
        assert_eq!(file & (READ_DIR | REFER), 0);
        assert_eq!(file & WRITE_FILE, WRITE_FILE);
        assert_eq!(std::mem::size_of::<PathBeneath>(), 12);
        assert!(!scopes_signals(5));
        assert!(scopes_signals(6));
    }

    /// What the ruleset asks of the kernel at each ABI, from the first to
    /// one past the newest known: a field is set only where the size
    /// handed over reaches it, so an older kernel is never asked for a
    /// right or scope it lacks, and is not handed a field it would refuse.
    #[test]
    fn each_abi_is_asked_only_for_what_it_has() {
        for abi in 1..=7 {
            let size = attr_size(abi);
            let net = handled_net(abi, Network::Off);
            let scopes = scoped(abi);
            assert_eq!(net != 0, abi >= 4, "abi {abi}");
            assert_eq!(scopes != 0, abi >= SCOPES_ABI, "abi {abi}");
            assert!(net == 0 || size >= 16, "abi {abi}: net past the size");
            assert!(scopes == 0 || size >= 24, "abi {abi}: scopes past the size");
            assert_eq!(handled_net(abi, Network::On), 0);
        }
        assert_eq!(scoped(6), SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL);
        assert_eq!(attr_size(5), 16);
        assert_eq!(attr_size(6), 24);
    }
}
