// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A profile enforced by the Linux kernel: Landlock file-access rules
//! (and, where the kernel knows them, no abstract Unix sockets or signals
//! outside the server's own processes), and a seccomp filter. The filter
//! always refuses a new Unix socket, so a server cannot reach the
//! person's other services on this computer (the desktop's message bus
//! and the key store behind it among them; a socket pair between its own
//! processes still works), and with the network off it refuses an
//! internet or packet socket too. The ruleset and the filter are built
//! before the start; the child enters them between its fork and its exec
//! with plain system calls, adding first the one rule only it can make:
//! reading its own entry in `/proc` (`/proc/self`, which names the
//! process that opens it), so no other process's entry is readable.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::sandbox::{Profile, DEVICES};

const CREATE_RULESET: libc::c_long = 444;
const ADD_RULE: libc::c_long = 445;
const RESTRICT_SELF: libc::c_long = 446;
const CREATE_RULESET_VERSION: libc::c_long = 1;
const RULE_PATH_BENEATH: libc::c_long = 1;

const EXECUTE: u64 = 1 << 0;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const REFER: u64 = 1 << 13;
const TRUNCATE: u64 = 1 << 14;
const IOCTL_DEV: u64 = 1 << 15;
/// The thirteen rights the first version knows.
const FIRST: u64 = (1 << 13) - 1;
/// What reading means: files, folders, and running a program.
const READ: u64 = EXECUTE | READ_FILE | READ_DIR;
/// The rights a rule on a file (not a folder) may name.
const OF_A_FILE: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE | IOCTL_DEV;

/// The kernel's name for this architecture in a system-call filter.
#[cfg(all(target_arch = "x86_64", target_endian = "little"))]
const ARCH: Option<u32> = Some(0xC000_003E);
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
const ARCH: Option<u32> = Some(0xC000_00B7);
#[cfg(not(all(
    any(target_arch = "x86_64", target_arch = "aarch64"),
    target_endian = "little"
)))]
const ARCH: Option<u32> = None;

/// Scopes (version 6): abstract Unix sockets and signals stay within the
/// server's own processes.
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

impl RulesetAttr {
    /// The attribute for version `abi`, and how much of it that version
    /// reads: a kernel refuses fields it does not know.
    fn for_abi(abi: u32) -> (Self, usize) {
        let attr = RulesetAttr {
            handled_access_fs: handled(abi),
            handled_access_net: 0,
            scoped: match abi >= 6 {
                true => SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL,
                false => 0,
            },
        };
        let size = match abi {
            ..=3 => 8,
            4 | 5 => 16,
            _ => 24,
        };
        (attr, size)
    }
}

#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// The kernel's Landlock version, if it has Landlock and this is an
/// architecture the filter knows.
pub(crate) fn abi() -> Option<u32> {
    ARCH?;
    // SAFETY: a plain system call that only asks for a number.
    let abi = unsafe {
        libc::syscall(
            CREATE_RULESET,
            std::ptr::null::<RulesetAttr>(),
            0 as libc::size_t,
            CREATE_RULESET_VERSION,
        )
    };
    u32::try_from(abi).ok().filter(|abi| *abi >= 1)
}

/// The rights version `abi` knows: all of them are handled, so all are
/// refused where no rule allows them.
fn handled(abi: u32) -> u64 {
    let mut rights = FIRST;
    if abi >= 2 {
        rights |= REFER;
    }
    if abi >= 3 {
        rights |= TRUNCATE;
    }
    if abi >= 5 {
        rights |= IOCTL_DEV;
    }
    rights
}

/// Allow `rights` (those the ruleset handles, and a file takes) beneath
/// `path`. A path that is not there allows nothing.
fn allow(ruleset: &OwnedFd, path: &Path, rights: u64) -> io::Result<()> {
    let at = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_CLOEXEC)
        .open(path)?;
    let rights = match at.metadata()?.is_dir() {
        true => rights,
        false => rights & OF_A_FILE,
    };
    let rule = PathBeneathAttr {
        allowed_access: rights,
        parent_fd: at.as_raw_fd(),
    };
    // SAFETY: a plain system call on a ruleset and a rule that live here.
    let added = unsafe {
        libc::syscall(
            ADD_RULE,
            ruleset.as_raw_fd() as libc::c_long,
            RULE_PATH_BENEATH,
            &rule as *const PathBeneathAttr,
            0 as libc::c_long,
        )
    };
    match added {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

const fn op(code: u16, jt: u8, jf: u8, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// Where a system call's fields are in what the filter sees.
const NUMBER: u32 = 0;
const ARCHITECTURE: u32 = 4;
const FIRST_ARGUMENT: u32 = 16;
/// Filter instructions: load a word, jump if equal, jump if at least,
/// return.
const LOAD: u16 = 0x20;
const EQUAL: u16 = 0x15;
const AT_LEAST: u16 = 0x35;
const RETURN: u16 = 0x06;
const ALLOW: u32 = 0x7fff_0000;
const KILL: u32 = 0x8000_0000;
const fn errno(e: i32) -> u32 {
    0x0005_0000 | e as u32
}

/// The filter: a new Unix socket fails with `EACCES`, and with the
/// network off (`network` false) so does an internet or packet socket;
/// the ring interface that could make one unseen is not there; a call
/// made as another architecture stops the process.
fn filter(arch: u32, network: bool) -> Vec<libc::sock_filter> {
    let mut filter = vec![
        op(LOAD, 0, 0, ARCHITECTURE),
        op(EQUAL, 1, 0, arch),
        op(RETURN, 0, 0, KILL),
        op(LOAD, 0, 0, NUMBER),
    ];
    if cfg!(target_arch = "x86_64") {
        // The same calls under their other (x32) numbers.
        filter.push(op(AT_LEAST, 0, 1, 0x4000_0000));
        filter.push(op(RETURN, 0, 0, errno(libc::ENOSYS)));
    }
    filter.extend([
        op(EQUAL, 0, 1, libc::SYS_io_uring_setup as u32),
        op(RETURN, 0, 0, errno(libc::ENOSYS)),
        op(EQUAL, 1, 0, libc::SYS_socket as u32),
        op(RETURN, 0, 0, ALLOW),
        // The family is an int: the low word of the first argument.
        op(LOAD, 0, 0, FIRST_ARGUMENT),
    ]);
    let mut refused = vec![libc::AF_UNIX as u32];
    if !network {
        refused.extend([libc::AF_INET, libc::AF_INET6, libc::AF_PACKET].map(|f| f as u32));
    }
    // Each family refused jumps over the ones after it and the allowing
    // return, to the refusal at the end.
    let count = refused.len();
    for (at, family) in refused.into_iter().enumerate() {
        filter.push(op(EQUAL, (count - at) as u8, 0, family));
    }
    filter.push(op(RETURN, 0, 0, ALLOW));
    filter.push(op(RETURN, 0, 0, errno(libc::EACCES)));
    filter
}

/// A profile ready to be entered by a child.
pub(crate) struct Confined {
    ruleset: OwnedFd,
    filter: Vec<libc::sock_filter>,
    /// The rights the ruleset handles.
    handled: u64,
}

impl Confined {
    /// The ruleset and the filter for `profile`; `None` where the kernel
    /// cannot enforce it.
    pub(crate) fn prepare(profile: &Profile) -> Option<Self> {
        let arch = ARCH?;
        let (attr, size) = RulesetAttr::for_abi(abi()?);
        let handled = attr.handled_access_fs;
        // SAFETY: a plain system call; the descriptor it returns is owned
        // here, and closed in the child when the command starts (the
        // kernel opens it close-on-exec).
        let ruleset = unsafe {
            let fd = libc::syscall(
                CREATE_RULESET,
                &attr as *const RulesetAttr,
                size,
                0 as libc::c_long,
            );
            if fd < 0 {
                return None;
            }
            OwnedFd::from_raw_fd(fd as i32)
        };
        // The home must be writable, or nothing is started. Anything
        // else that is not there, or cannot be opened, allows nothing.
        allow(&ruleset, &profile.home, handled).ok()?;
        for path in &profile.write {
            let _ = allow(&ruleset, path, handled);
        }
        for path in &profile.read {
            let _ = allow(&ruleset, path, READ & handled);
        }
        for device in DEVICES {
            let _ = allow(&ruleset, Path::new(device), OF_A_FILE & !EXECUTE & handled);
        }
        Some(Self {
            ruleset,
            filter: filter(arch, profile.network),
            handled,
        })
    }

    /// Enter the profile: for the child, between its fork and its exec.
    /// Plain system calls only, nothing allocated and no lock taken.
    pub(crate) fn enter(&self) -> io::Result<()> {
        // SAFETY: plain system calls on a descriptor and a filter this
        // holds; none of them allocates.
        unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = self.ruleset.as_raw_fd() as libc::c_long;
            // This process's own entry: opened here, in the child, so it
            // names the server and not the engine. Without `/proc` it
            // allows nothing. The descriptor is kept open across the exec
            // (a path-only one, of the server's own entry) so the entry
            // the rule names stays the one the kernel looks up. Programs
            // the server starts have entries of their own, which this
            // rule does not give them.
            let own = libc::open(c"/proc/self".as_ptr(), libc::O_PATH | libc::O_DIRECTORY);
            if own >= 0 {
                let rule = PathBeneathAttr {
                    allowed_access: READ & self.handled,
                    parent_fd: own,
                };
                let added = libc::syscall(
                    ADD_RULE,
                    fd,
                    RULE_PATH_BENEATH,
                    &rule as *const PathBeneathAttr,
                    0 as libc::c_long,
                );
                if added != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            if libc::syscall(RESTRICT_SELF, fd, 0 as libc::c_long) != 0 {
                return Err(io::Error::last_os_error());
            }
            let program = libc::sock_fprog {
                len: self.filter.len() as libc::c_ushort,
                filter: self.filter.as_ptr() as *mut libc::sock_filter,
            };
            let mode = libc::SECCOMP_MODE_FILTER as libc::c_ulong;
            if libc::prctl(libc::PR_SET_SECCOMP, mode, &program as *const _) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_version_handles_the_rights_it_knows() {
        assert_eq!(handled(1), 0x1fff);
        assert_eq!(handled(2), 0x3fff);
        assert_eq!(handled(3), 0x7fff);
        assert_eq!(handled(4), 0x7fff);
        assert_eq!(handled(5), 0xffff);
        assert_eq!(handled(6), 0xffff);
        assert_eq!(handled(9), 0xffff);
    }

    #[test]
    fn every_jump_of_the_filter_lands_inside_it_and_each_family_on_the_refusal() {
        for network in [true, false] {
            let filter = filter(ARCH.unwrap_or(0), network);
            for (at, step) in filter.iter().enumerate() {
                if step.code == EQUAL || step.code == AT_LEAST {
                    let furthest = at + 1 + usize::from(step.jt.max(step.jf));
                    assert!(furthest < filter.len(), "step {at} jumps out");
                }
            }
            let refusal = filter.len() - 1;
            assert_eq!(filter[refusal].k, errno(libc::EACCES));
            assert_eq!(filter[refusal - 1].k, ALLOW);
            let families: Vec<u32> = filter
                .iter()
                .enumerate()
                .skip_while(|(_, s)| s.k != FIRST_ARGUMENT)
                .filter(|(_, s)| s.code == EQUAL)
                .map(|(at, s)| {
                    assert_eq!(at + 1 + usize::from(s.jt), refusal);
                    s.k
                })
                .collect();
            let mut expected = vec![libc::AF_UNIX as u32];
            if !network {
                expected.extend([libc::AF_INET as u32, libc::AF_INET6 as u32]);
                expected.push(libc::AF_PACKET as u32);
            }
            assert_eq!(families, expected);
        }
    }

    #[test]
    fn each_version_is_given_only_the_fields_it_knows() {
        let (old, size) = RulesetAttr::for_abi(3);
        assert_eq!((size, old.scoped), (8, 0));
        assert_eq!(RulesetAttr::for_abi(5).1, 16);
        let (new, size) = RulesetAttr::for_abi(6);
        assert_eq!(size, 24);
        assert_eq!(new.scoped, SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL);
        assert_eq!(new.handled_access_net, 0);
    }
}
