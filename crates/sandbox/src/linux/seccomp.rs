// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The seccomp filter, built as classic BPF before the fork and installed
//! last in the child.
//!
//! - A call from another ABI (32-bit, or x32 on x86-64) kills the process,
//!   so no second table of call numbers slips past.
//! - Calls a command never needs, that would undo the sandbox or reach
//!   around it, fail with `EPERM` ([`DENIED`]): tracing other processes,
//!   namespaces, mounts, modules, keyrings, BPF, performance counters and
//!   io_uring (whose requests seccomp never sees). `setsid` and `setpgid`
//!   fail too: a command that left its process group would outlive the
//!   kill that ends the group. So do System V shared memory, semaphores
//!   and message queues, and POSIX message queues: the kernel keeps them
//!   per user, not per path, so without an IPC namespace a command could
//!   read and overwrite the person's.
//! - Calls that can act on another process of the same user by its id
//!   work on the caller alone ([`OWN_ONLY`]): resource limits, priority
//!   and scheduling. Lowering another process's CPU limit kills it as a
//!   signal would.
//! - `clone` with any namespace flag fails too, as `unshare` would.
//!   `clone3` passes its flags in memory the filter cannot read, so it
//!   fails with `ENOSYS` and the C library falls back to `clone`.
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

/// The low 32 bits of argument `index`. Process ids and the small integers
/// checked here are 32 bits wide: the kernel reads no more of them.
const fn arg(index: u32) -> u32 {
    OFFSET_ARG0 + 8 * index
}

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
    // Kept by the kernel per user, with no path for Landlock to refuse.
    libc::SYS_shmget,
    libc::SYS_shmat,
    libc::SYS_shmctl,
    libc::SYS_shmdt,
    libc::SYS_semget,
    libc::SYS_semop,
    libc::SYS_semtimedop,
    libc::SYS_semctl,
    libc::SYS_msgget,
    libc::SYS_msgsnd,
    libc::SYS_msgrcv,
    libc::SYS_msgctl,
    libc::SYS_mq_open,
    libc::SYS_mq_unlink,
    libc::SYS_mq_timedsend,
    libc::SYS_mq_timedreceive,
    libc::SYS_mq_notify,
    libc::SYS_mq_getsetattr,
];

/// `PRIO_PROCESS` and `IOPRIO_WHO_PROCESS`: one process, not a group or
/// every process of a user.
const PRIO_PROCESS: u32 = 0;
const IOPRIO_WHO_PROCESS: u32 = 1;

/// Calls that take a process id and are allowed on the caller alone: each
/// `(argument, value)` must hold, or the call fails with `EPERM`. An id of
/// 0 names the caller. The kernel lets a process do these to any other of
/// the same user, the engine among them.
const OWN_ONLY: &[(libc::c_long, &[(u32, u32)])] = &[
    (libc::SYS_prlimit64, &[(0, 0)]),
    (libc::SYS_setpriority, &[(0, PRIO_PROCESS), (1, 0)]),
    (libc::SYS_ioprio_set, &[(0, IOPRIO_WHO_PROCESS), (1, 0)]),
    (libc::SYS_sched_setscheduler, &[(0, 0)]),
    (libc::SYS_sched_setparam, &[(0, 0)]),
    (libc::SYS_sched_setattr, &[(0, 0)]),
    (libc::SYS_sched_setaffinity, &[(0, 0)]),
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
    // Each block is skipped whole unless the call is its own, and ends by
    // returning, so A still holds the call number after it.
    for &(nr, checks) in OWN_ONLY {
        let n = checks.len() as u8;
        p.push(jump(JEQ_K, nr as u32, 0, 2 * n + 2));
        for (i, &(index, value)) in checks.iter().enumerate() {
            p.push(stmt(LD_W_ABS, arg(index)));
            // Equal: on to the next check, or to the allow after the last.
            // Not equal: to the refusal that follows the allow.
            p.push(jump(JEQ_K, value, 0, 2 * (n - i as u8) - 1));
        }
        p.push(stmt(RET_K, RET_ALLOW));
        p.push(stmt(RET_K, RET_ERRNO | libc::EPERM as u32));
    }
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
#[path = "seccomp_tests.rs"]
mod tests;
