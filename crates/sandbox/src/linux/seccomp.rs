// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The seccomp filter, built as classic BPF before the fork and installed
//! last in the child.
//!
//! - A call from another ABI (32-bit, or x32 on x86-64) kills the process,
//!   so no second table of call numbers slips past.
//! - Calls a command never needs, that would undo the sandbox or reach
//!   around it, fail with `EPERM`: tracing other processes, namespaces,
//!   mounts, modules, keyrings, BPF, performance counters and io_uring
//!   (whose requests seccomp never sees). `setsid` and `setpgid` fail too:
//!   a command that left its process group would outlive the kill that
//!   ends the group. `clone` with any namespace flag
//!   fails too, as `unshare` would. `clone3` passes its flags in memory
//!   the filter cannot read, so it fails with `ENOSYS` and the C library
//!   falls back to `clone`.
//! - With the network off, `socket` fails with `EACCES` for every family,
//!   Unix sockets too: Landlock does not decide who may connect to a Unix
//!   socket by its path, and the engine's own sockets have paths.
//!   `socketpair` still works, so a command can talk to its own children.

use std::io;

use crate::policy::Network;

const LD_W_ABS: u16 = 0x20;
const JEQ_K: u16 = 0x15;
const JGE_K: u16 = 0x35;
const JSET_K: u16 = 0x45;
const RET_K: u16 = 0x06;

const RET_KILL_PROCESS: u32 = 0x8000_0000;
const RET_ERRNO: u32 = 0x0005_0000;
const RET_ALLOW: u32 = 0x7fff_0000;

const OFFSET_NR: u32 = 0;
const OFFSET_ARCH: u32 = 4;
/// The low 32 bits of the first argument (little-endian on both arches).
const OFFSET_ARG0: u32 = 16;

/// Every namespace flag `clone` takes. `CLONE_NEWTIME` shares its bit with
/// the exit signal there, so only `unshare` and `clone3` can pass it, and
/// both are refused whole.
const CLONE_NAMESPACES: u32 = (libc::CLONE_NEWNS
    | libc::CLONE_NEWCGROUP
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET) as u32;

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xC000_00B7;

/// x32 calls carry this bit on x86-64.
#[cfg(target_arch = "x86_64")]
const X32_BIT: u32 = 0x4000_0000;

/// Calls refused to every sandboxed command.
const DENIED: &[libc::c_long] = &[
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_fsopen,
    libc::SYS_fsmount,
    libc::SYS_fsconfig,
    libc::SYS_fspick,
    libc::SYS_move_mount,
    libc::SYS_open_tree,
    libc::SYS_mount_setattr,
    libc::SYS_open_by_handle_at,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_kexec_load,
    libc::SYS_kexec_file_load,
    libc::SYS_reboot,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_acct,
    libc::SYS_quotactl,
    // Leaving the process group would escape the kill that ends it.
    libc::SYS_setsid,
    libc::SYS_setpgid,
];

fn stmt(code: u16, k: u32) -> libc::sock_filter {
    libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}

fn jump(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// The filter's program.
pub fn program(network: Network) -> Vec<libc::sock_filter> {
    let mut p = vec![
        stmt(LD_W_ABS, OFFSET_ARCH),
        jump(JEQ_K, ARCH, 1, 0),
        stmt(RET_K, RET_KILL_PROCESS),
        stmt(LD_W_ABS, OFFSET_NR),
    ];
    #[cfg(target_arch = "x86_64")]
    {
        p.push(jump(JGE_K, X32_BIT, 0, 1));
        p.push(stmt(RET_K, RET_KILL_PROCESS));
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = JGE_K;
    for &nr in DENIED {
        p.push(jump(JEQ_K, nr as u32, 0, 1));
        p.push(stmt(RET_K, RET_ERRNO | libc::EPERM as u32));
    }
    if network == Network::Off {
        p.push(jump(JEQ_K, libc::SYS_socket as u32, 0, 1));
        p.push(stmt(RET_K, RET_ERRNO | libc::EACCES as u32));
    }
    p.push(jump(JEQ_K, libc::SYS_clone3 as u32, 0, 1));
    p.push(stmt(RET_K, RET_ERRNO | libc::ENOSYS as u32));
    // Last of the checks on the call number: past here A holds an argument.
    p.push(jump(JEQ_K, libc::SYS_clone as u32, 0, 3));
    p.push(stmt(LD_W_ABS, OFFSET_ARG0));
    p.push(jump(JSET_K, CLONE_NAMESPACES, 0, 1));
    p.push(stmt(RET_K, RET_ERRNO | libc::EPERM as u32));
    p.push(stmt(RET_K, RET_ALLOW));
    p
}

/// In the child: install `program`. `PR_SET_NO_NEW_PRIVS` is already set.
pub fn install(program: &[libc::sock_filter]) -> io::Result<()> {
    let fprog = libc::sock_fprog {
        len: program.len() as libc::c_ushort,
        filter: program.as_ptr() as *mut libc::sock_filter,
    };
    let rc = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER as libc::c_ulong,
            &fprog as *const libc::sock_fprog,
            0,
            0,
        )
    };
    crate::unix::check(rc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_checks_the_arch_first_and_ends_by_allowing() {
        let off = program(Network::Off);
        let on = program(Network::On);
        assert_eq!(off[0].k, OFFSET_ARCH);
        assert_eq!(off[1].k, ARCH);
        assert_eq!(off.last().unwrap().k, RET_ALLOW);
        assert_eq!(off.len(), on.len() + 2);
        assert!(off.len() < 256, "every jump offset fits in a byte");
        assert!(off.windows(2).any(
            |w| w[0].k == libc::SYS_clone3 as u32 && w[1].k == RET_ERRNO | libc::ENOSYS as u32
        ));
        let clone = off
            .iter()
            .position(|i| i.code == JEQ_K && i.k == libc::SYS_clone as u32)
            .unwrap();
        assert_eq!(off[clone + 1].k, OFFSET_ARG0);
        assert_eq!(off[clone + 2].k, CLONE_NAMESPACES);
        for nr in [libc::SYS_setsid, libc::SYS_setpgid] {
            let at = off
                .iter()
                .position(|i| i.code == JEQ_K && i.k == nr as u32)
                .unwrap();
            assert_eq!(off[at + 1].k, RET_ERRNO | libc::EPERM as u32);
        }
        assert!(!on
            .iter()
            .any(|i| i.k == libc::SYS_socket as u32 && i.code == JEQ_K));
    }
}
