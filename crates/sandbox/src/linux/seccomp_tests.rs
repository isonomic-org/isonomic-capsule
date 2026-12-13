// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The filter's program, run here as the kernel would run it, so what it
//! decides is checked on every machine, whatever its kernel offers.

use super::*;

const LD: u16 = LD_W_ABS;

/// What the filter returns for call `nr` with `args`, from this arch.
fn verdict_from(arch: u32, network: Network, nr: libc::c_long, args: [u64; 6]) -> u32 {
    // The kernel's `seccomp_data`: number, arch, instruction pointer, args.
    let mut data = Vec::with_capacity(64);
    data.extend_from_slice(&(nr as u32).to_ne_bytes());
    data.extend_from_slice(&arch.to_ne_bytes());
    data.extend_from_slice(&0u64.to_ne_bytes());
    for arg in args {
        data.extend_from_slice(&arg.to_ne_bytes());
    }
    let program = program(network);
    let (mut pc, mut a) = (0usize, 0u32);
    loop {
        let i = program[pc];
        pc += 1;
        let taken = match i.code {
            LD => {
                let at = i.k as usize;
                a = u32::from_ne_bytes(data[at..at + 4].try_into().unwrap());
                continue;
            }
            RET_K => return i.k,
            JEQ_K => a == i.k,
            JGE_K => a >= i.k,
            JSET_K => a & i.k != 0,
            other => panic!("unknown instruction {other:#x}"),
        };
        pc += usize::from(if taken { i.jt } else { i.jf });
    }
}

fn verdict(network: Network, nr: libc::c_long, args: [u64; 6]) -> u32 {
    verdict_from(ARCH, network, nr, args)
}

const EPERM: u32 = RET_ERRNO | libc::EPERM as u32;
const NONE: [u64; 6] = [0; 6];

fn first(arg0: u64) -> [u64; 6] {
    [arg0, 0, 0, 0, 0, 0]
}

#[test]
fn another_arch_is_killed_and_an_ordinary_call_is_allowed() {
    assert_eq!(
        verdict_from(ARCH ^ 1, Network::On, libc::SYS_read, NONE),
        RET_KILL_PROCESS
    );
    for network in [Network::On, Network::Off] {
        for nr in [libc::SYS_read, libc::SYS_write, libc::SYS_execve] {
            assert_eq!(verdict(network, nr, NONE), RET_ALLOW);
        }
        assert_eq!(verdict(network, libc::SYS_socketpair, NONE), RET_ALLOW);
    }
}

#[test]
fn every_denied_call_fails_whatever_the_network() {
    for network in [Network::On, Network::Off] {
        for &nr in DENIED {
            assert_eq!(verdict(network, nr, NONE), EPERM, "call {nr}");
            assert_eq!(verdict(network, nr, [u64::MAX; 6]), EPERM, "call {nr}");
        }
    }
}

#[test]
fn shared_memory_semaphores_and_message_queues_are_denied() {
    for nr in [
        libc::SYS_shmget,
        libc::SYS_shmat,
        libc::SYS_shmctl,
        libc::SYS_semget,
        libc::SYS_semop,
        libc::SYS_semctl,
        libc::SYS_msgget,
        libc::SYS_msgsnd,
        libc::SYS_msgrcv,
        libc::SYS_mq_open,
        libc::SYS_mq_unlink,
    ] {
        assert!(DENIED.contains(&nr), "call {nr}");
    }
}

#[test]
fn the_command_cannot_leave_its_group() {
    for nr in [libc::SYS_setsid, libc::SYS_setpgid] {
        assert_eq!(verdict(Network::On, nr, NONE), EPERM);
    }
}

#[test]
fn sockets_open_only_with_the_network_on() {
    let refused = RET_ERRNO | libc::EACCES as u32;
    for family in [libc::AF_UNIX, libc::AF_INET, libc::AF_INET6] {
        let args = first(family as u64);
        assert_eq!(verdict(Network::Off, libc::SYS_socket, args), refused);
        assert_eq!(verdict(Network::On, libc::SYS_socket, args), RET_ALLOW);
    }
}

#[test]
fn clone_makes_processes_and_threads_but_no_namespace() {
    let enosys = RET_ERRNO | libc::ENOSYS as u32;
    assert_eq!(verdict(Network::On, libc::SYS_clone3, NONE), enosys);
    let fork = first(libc::SIGCHLD as u64);
    assert_eq!(verdict(Network::On, libc::SYS_clone, fork), RET_ALLOW);
    let thread = first((libc::CLONE_VM | libc::CLONE_THREAD | libc::CLONE_SIGHAND) as u64);
    assert_eq!(verdict(Network::On, libc::SYS_clone, thread), RET_ALLOW);
    for flag in [
        libc::CLONE_NEWUSER,
        libc::CLONE_NEWPID,
        libc::CLONE_NEWNET,
        libc::CLONE_NEWIPC,
        libc::CLONE_NEWNS,
        libc::CLONE_NEWUTS,
        libc::CLONE_NEWCGROUP,
    ] {
        let args = first((flag | libc::SIGCHLD) as u64);
        assert_eq!(verdict(Network::On, libc::SYS_clone, args), EPERM);
    }
}

#[test]
fn limits_priority_and_scheduling_reach_the_caller_alone() {
    let other = 4321u64;
    for network in [Network::On, Network::Off] {
        for nr in [
            libc::SYS_prlimit64,
            libc::SYS_sched_setscheduler,
            libc::SYS_sched_setparam,
            libc::SYS_sched_setattr,
            libc::SYS_sched_setaffinity,
        ] {
            assert_eq!(verdict(network, nr, first(0)), RET_ALLOW, "call {nr}");
            assert_eq!(verdict(network, nr, first(other)), EPERM, "call {nr}");
            // Only the low half of the id is read, by the kernel too.
            assert_eq!(verdict(network, nr, first(1 << 32)), RET_ALLOW);
        }
        let which_who = |which: u32, who: u64| [u64::from(which), who, 0, 0, 0, 0];
        let nr = libc::SYS_setpriority;
        assert_eq!(verdict(network, nr, which_who(PRIO_PROCESS, 0)), RET_ALLOW);
        assert_eq!(verdict(network, nr, which_who(PRIO_PROCESS, other)), EPERM);
        // Its group, and every process of the user.
        assert_eq!(verdict(network, nr, which_who(1, 0)), EPERM);
        assert_eq!(verdict(network, nr, which_who(2, 0)), EPERM);
        let nr = libc::SYS_ioprio_set;
        let own = which_who(IOPRIO_WHO_PROCESS, 0);
        assert_eq!(verdict(network, nr, own), RET_ALLOW);
        assert_eq!(
            verdict(network, nr, which_who(IOPRIO_WHO_PROCESS, other)),
            EPERM
        );
        assert_eq!(verdict(network, nr, which_who(3, 0)), EPERM);
        // Reading them is not refused.
        assert_eq!(verdict(network, libc::SYS_getpriority, first(1)), RET_ALLOW);
    }
}

#[test]
fn the_program_fits_the_kernel_s_limits() {
    let off = program(Network::Off);
    assert_eq!(off[0].k, OFFSET_ARCH);
    assert_eq!(off.last().unwrap().k, RET_ALLOW);
    assert_eq!(off.len(), program(Network::On).len() + 2);
    assert!(off.len() < 4096, "the kernel takes no longer program");
    // Every jump lands inside the program.
    for (at, i) in off.iter().enumerate() {
        if matches!(i.code, JEQ_K | JGE_K | JSET_K) {
            assert!(at + 1 + usize::from(i.jt.max(i.jf)) < off.len());
        }
    }
}
