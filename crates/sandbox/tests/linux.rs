// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Linux backend against the real kernel, with this binary as the
//! command (see `support`). Each check runs without namespaces, as on a
//! kernel that forbids them, and with them when the kernel allows them.
//! A kernel without Landlock cannot run any of this, and that fails the
//! tests: they never pass by doing nothing. What the backend decides
//! without a kernel (the seccomp program, the Landlock rights, who is
//! offered commands) is unit-tested beside the code, on every machine.

#![cfg(target_os = "linux")]

mod support;

use std::os::unix::process::ExitStatusExt;

use sandbox::linux::LinuxSandbox;
use sandbox::{Limits, Network, Sandbox};
use support::{path, result, run, run_command, signal_fifo, Layout, PROBE};

/// Not a test: the command's side of every test below.
#[test]
fn probe() {
    if let Ok(action) = std::env::var(PROBE) {
        support::act(&action);
    }
}

/// The backend in each form this kernel supports: always without
/// namespaces, and with them where the kernel allows.
fn backends() -> Vec<LinuxSandbox> {
    let full = LinuxSandbox::probe()
        .expect("these tests need a kernel with Landlock; without it the engine runs no command");
    let mut all = vec![full.without_namespaces()];
    if full.namespaces() {
        all.push(full);
    } else {
        eprintln!("namespaces unavailable here: testing without them only");
    }
    all
}

async fn probe_result(
    sandbox: &LinuxSandbox,
    layout: &Layout,
    network: Network,
    action: &str,
) -> Result<(), i32> {
    let output = run(sandbox, layout, &layout.policy(network, action)).await;
    result(&output)
}

#[tokio::test]
async fn writes_land_only_inside_the_write_paths() {
    for sandbox in backends() {
        let layout = Layout::new();
        let inside = layout.work.join("made");
        let action = format!("write:{}", path(&inside));
        assert_eq!(
            probe_result(&sandbox, &layout, Network::Off, &action).await,
            Ok(())
        );
        assert_eq!(std::fs::read(&inside).unwrap(), b"x");

        let outside = layout.outside.join("planted");
        let action = format!("write:{}", path(&outside));
        let denied = probe_result(&sandbox, &layout, Network::Off, &action).await;
        assert_eq!(denied, Err(libc::EACCES), "{sandbox:?}");
        assert!(!outside.exists());
    }
}

#[tokio::test]
async fn reads_outside_the_policy_are_refused() {
    for sandbox in backends() {
        let layout = Layout::new();
        let action = format!("read:{}", path(&layout.outside.join("secret")));
        let denied = probe_result(&sandbox, &layout, Network::Off, &action).await;
        assert_eq!(denied, Err(libc::EACCES), "{sandbox:?}");
    }
}

#[tokio::test]
async fn with_the_network_off_no_socket_opens() {
    for sandbox in backends() {
        let layout = Layout::new();
        for family in ["inet", "inet6", "unix"] {
            let action = format!("socket:{family}");
            let denied = probe_result(&sandbox, &layout, Network::Off, &action).await;
            assert_eq!(denied, Err(libc::EACCES), "{family} {sandbox:?}");
        }
        let action = format!("unix:{}", path(&layout.work.join("socket")));
        let denied = probe_result(&sandbox, &layout, Network::Off, &action).await;
        assert_eq!(denied, Err(libc::EACCES), "{sandbox:?}");
        // Socket pairs, to its own children, still work.
        let pair = probe_result(&sandbox, &layout, Network::Off, "socketpair").await;
        assert_eq!(pair, Ok(()));
    }
}

#[tokio::test]
async fn with_the_network_on_sockets_open_and_connect() {
    for sandbox in backends() {
        let layout = Layout::new();
        for family in ["inet", "inet6", "unix"] {
            let action = format!("socket:{family}");
            let opened = probe_result(&sandbox, &layout, Network::On, &action).await;
            assert_eq!(opened, Ok(()), "{family} {sandbox:?}");
        }
        let action = format!("unix:{}", path(&layout.work.join("socket")));
        let connected = probe_result(&sandbox, &layout, Network::On, &action).await;
        assert_eq!(connected, Ok(()), "{sandbox:?}");
    }
}

/// A System V shared memory segment of the person's, mode 600, made
/// outside any sandbox and removed when dropped.
struct Segment(libc::c_int);

impl Segment {
    fn new() -> Self {
        let id = unsafe { libc::shmget(libc::IPC_PRIVATE, 4096, libc::IPC_CREAT | 0o600) };
        assert!(id >= 0, "{}", std::io::Error::last_os_error());
        Self(id)
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        unsafe { libc::shmctl(self.0, libc::IPC_RMID, std::ptr::null_mut()) };
    }
}

#[tokio::test]
async fn the_person_s_shared_memory_and_queues_are_out_of_reach() {
    let segment = Segment::new();
    for sandbox in backends() {
        let layout = Layout::new();
        for network in [Network::Off, Network::On] {
            let action = format!("shmat:{}", segment.0);
            let attached = probe_result(&sandbox, &layout, network, &action).await;
            assert_eq!(attached, Err(libc::EPERM), "{sandbox:?}");
            for kind in ["shm", "sem", "msg", "mq"] {
                let action = format!("ipc:{kind}");
                let made = probe_result(&sandbox, &layout, network, &action).await;
                assert_eq!(made, Err(libc::EPERM), "{kind} {sandbox:?}");
            }
        }
    }
}

#[tokio::test]
async fn limits_priority_and_scheduling_of_another_process_are_out_of_reach() {
    let engine = std::process::id();
    for sandbox in backends() {
        let layout = Layout::new();
        for call in ["prlimit", "priority", "ioprio", "scheduler", "affinity"] {
            let action = format!("reach:{call}:{engine}");
            let reached = probe_result(&sandbox, &layout, Network::Off, &action).await;
            assert_eq!(reached, Err(libc::EPERM), "{call} {sandbox:?}");
        }
        let own = probe_result(&sandbox, &layout, Network::Off, "own_limit").await;
        assert_eq!(own, Ok(()), "{sandbox:?}");
    }
}

#[tokio::test]
async fn the_environment_is_the_policy_s_alone() {
    for sandbox in backends() {
        let layout = Layout::new();
        let output = run(&sandbox, &layout, &layout.policy(Network::Off, "env")).await;
        let text = String::from_utf8_lossy(&output.stdout);
        let mut names: Vec<&str> = text
            .lines()
            .filter_map(|l| l.split_once("ENV ").map(|(_, r)| r))
            .map(|l| l.split('=').next().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["ISONOMIC_SANDBOX_PROBE", "LANG", "LC_ALL", "PATH", "TZ"]
        );
    }
}

#[tokio::test]
async fn calls_that_would_undo_the_sandbox_are_refused() {
    for sandbox in backends() {
        let layout = Layout::new();
        let denied = probe_result(&sandbox, &layout, Network::On, "unshare").await;
        assert_eq!(denied, Err(libc::EPERM));
    }
}

#[tokio::test]
async fn the_command_cannot_leave_its_process_group() {
    for sandbox in backends() {
        let layout = Layout::new();
        for action in ["setsid", "setpgid"] {
            let denied = probe_result(&sandbox, &layout, Network::On, action).await;
            assert_eq!(denied, Err(libc::EPERM), "{action} {sandbox:?}");
        }
    }
}

#[tokio::test]
async fn only_the_command_s_own_proc_directory_is_readable() {
    let engine = std::process::id();
    for sandbox in backends() {
        let layout = Layout::new();
        for file in ["cmdline", "environ", "status"] {
            let action = format!("read:/proc/{engine}/{file}");
            let other = probe_result(&sandbox, &layout, Network::On, &action).await;
            assert_eq!(other, Err(libc::EACCES), "{action} {sandbox:?}");
        }
        for action in ["read:/proc/self/status", "read:/proc/thread-self/stat"] {
            let own = probe_result(&sandbox, &layout, Network::On, action).await;
            assert_eq!(own, Ok(()), "{action} {sandbox:?}");
        }
        let system = probe_result(&sandbox, &layout, Network::On, "read:/proc/meminfo").await;
        assert_eq!(system, Ok(()), "{sandbox:?}");
    }
}

#[tokio::test]
async fn signals_reach_the_engine_only_when_the_backend_says_they_can() {
    let engine = std::process::id();
    for sandbox in backends() {
        let layout = Layout::new();
        let action = format!("kill:{engine}");
        let signalled = probe_result(&sandbox, &layout, Network::On, &action).await;
        let expected = match (sandbox.namespaces(), sandbox.abi() >= 6) {
            // In its own PID namespace the engine's id names nothing.
            (true, _) => Err(libc::ESRCH),
            // Landlock's signal scope refuses it.
            (false, true) => Err(libc::EPERM),
            (false, false) => Ok(()),
        };
        assert_eq!(signalled, expected, "{sandbox:?}");
        assert_eq!(sandbox.confines_signals(), expected.is_err(), "{sandbox:?}");
    }
}

#[tokio::test]
async fn with_namespaces_the_command_is_the_first_process_it_can_see() {
    for sandbox in backends() {
        let layout = Layout::new();
        let output = run(&sandbox, &layout, &layout.policy(Network::Off, "pid")).await;
        let text = String::from_utf8_lossy(&output.stdout);
        let first = text.lines().any(|l| l.ends_with("PID 1"));
        assert_eq!(first, sandbox.namespaces(), "{text} {sandbox:?}");
    }
}

#[tokio::test]
async fn the_command_s_exit_code_and_fatal_signal_come_through() {
    for sandbox in backends() {
        let layout = Layout::new();
        let output = run(&sandbox, &layout, &layout.policy(Network::Off, "exit:7")).await;
        assert_eq!(output.status.unwrap().code(), Some(7), "{sandbox:?}");
        let output = run(&sandbox, &layout, &layout.policy(Network::Off, "fault")).await;
        let status = output.status.unwrap();
        assert_eq!(status.signal(), Some(libc::SIGSEGV), "{output:?}");
    }
}

#[tokio::test]
async fn clone_cannot_make_namespaces_but_threads_still_start() {
    for sandbox in backends() {
        let layout = Layout::new();
        let clone = probe_result(&sandbox, &layout, Network::On, "clone_ns").await;
        assert_eq!(clone, Err(libc::EPERM), "{sandbox:?}");
        let clone3 = probe_result(&sandbox, &layout, Network::On, "clone3").await;
        assert_eq!(clone3, Err(libc::ENOSYS), "{sandbox:?}");
        let thread = probe_result(&sandbox, &layout, Network::On, "thread").await;
        assert_eq!(thread, Ok(()), "{sandbox:?}");
    }
}

#[tokio::test]
async fn output_ends_when_the_command_does_even_if_it_left_a_child() {
    for sandbox in backends() {
        let layout = Layout::new();
        let policy = layout.policy(Network::Off, "background");
        let output = run(&sandbox, &layout, &policy).await;
        assert!(!output.timed_out, "{output:?}");
        assert!(output.status.unwrap().success(), "{output:?}");
        assert_eq!(result(&output), Ok(()));
    }
}

#[tokio::test]
async fn the_deadline_kills_the_command_and_keeps_what_it_printed() {
    for sandbox in backends() {
        let layout = Layout::new();
        let fifo = layout.work.join("printed");
        let deadline = signal_fifo(&fifo);
        let policy = layout.policy(Network::Off, &format!("spew:{}", path(&fifo)));
        let child = sandbox.spawn(&layout.command("probe"), &policy).unwrap();
        let output = child.output_until(1024, deadline).await.unwrap();
        assert!(output.timed_out, "{output:?}");
        assert_eq!(output.status, None);
        assert_eq!(output.stdout.len(), 1024);
        assert!(output.truncated);
    }
}

#[tokio::test]
async fn the_file_size_limit_holds() {
    for sandbox in backends() {
        let layout = Layout::new();
        let action = format!("big:{}", path(&layout.work.join("big")));
        let mut policy = layout.policy(Network::Off, &action);
        policy.limits = Limits {
            file_bytes: Some(4096),
            ..Limits::default()
        };
        let output = run(&sandbox, &layout, &policy).await;
        match sandbox.namespaces() {
            // The first process of a PID namespace is not killed by the
            // signal the limit sends; its write fails.
            true => assert_eq!(result(&output), Err(libc::EFBIG), "{sandbox:?}"),
            false => {
                let status = output.status.unwrap();
                assert_eq!(status.signal(), Some(libc::SIGXFSZ), "{output:?}");
            }
        }
        assert!(std::fs::metadata(layout.work.join("big")).unwrap().len() <= 4096);
    }
}

#[tokio::test]
async fn the_memory_limit_holds_for_what_a_process_can_write() {
    for sandbox in backends() {
        let layout = Layout::new();
        let limited = |action: &str| {
            let mut policy = layout.policy(Network::Off, action);
            policy.limits.memory_bytes = Some(64 << 20);
            policy
        };
        let small = run(&sandbox, &layout, &limited("alloc:1048576")).await;
        assert_eq!(result(&small), Ok(()), "{sandbox:?}");
        let large = run(&sandbox, &layout, &limited("alloc:268435456")).await;
        assert_eq!(result(&large), Err(libc::ENOMEM), "{sandbox:?}");
    }
}

/// Threads of this process that stay until dropped, so the person runs at
/// least that many whatever else this machine does.
struct Held(Vec<std::sync::mpsc::Sender<()>>);

impl Held {
    fn threads(count: usize) -> Self {
        let hold = |_| {
            let (release, wait) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || wait.recv());
            release
        };
        Self((0..count).map(hold).collect())
    }
}

#[tokio::test]
async fn with_namespaces_the_process_limit_counts_the_command_s_own_alone() {
    const LIMIT: usize = 8;
    if unsafe { libc::geteuid() } == 0 {
        return eprintln!("root: the kernel does not enforce the process limit");
    }
    // The person already runs more than the limit, outside the command.
    let held = Held::threads(3 * LIMIT);
    for sandbox in backends().into_iter().filter(LinuxSandbox::namespaces) {
        let layout = Layout::new();
        let mut policy = layout.policy(Network::Off, "fill:64");
        policy.limits.processes = Some(LIMIT as u64);
        let output = run(&sandbox, &layout, &policy).await;
        // It filled its own count to the limit exactly, then was refused.
        let text = String::from_utf8_lossy(&output.stdout);
        let tasks = format!("TASKS {LIMIT}");
        assert!(text.lines().any(|l| l.ends_with(&tasks)), "{text}");
        assert_eq!(result(&output), Err(libc::EAGAIN), "{sandbox:?}");
    }
    assert_eq!(held.0.len(), 3 * LIMIT);
}

#[tokio::test]
async fn without_namespaces_the_process_limit_caps_what_the_person_runs() {
    if unsafe { libc::geteuid() } == 0 {
        return eprintln!("root: the kernel does not enforce the process limit");
    }
    let held = Held::threads(8);
    let sandbox = backends().remove(0);
    assert!(!sandbox.namespaces());
    let layout = Layout::new();
    let mut policy = layout.policy(Network::Off, "thread");
    // Fewer than the person already runs: not one more may start.
    policy.limits.processes = Some(4);
    let output = run(&sandbox, &layout, &policy).await;
    assert_eq!(result(&output), Err(libc::EAGAIN), "{sandbox:?}");
    assert_eq!(held.0.len(), 8);
}

#[tokio::test]
async fn a_limit_above_the_engine_s_own_is_lowered_to_it() {
    let mut own = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut own) }, 0);
    if own.rlim_max == libc::RLIM_INFINITY {
        return eprintln!("skipped: no hard limit on open files here");
    }
    for sandbox in backends() {
        let layout = Layout::new();
        let mut policy = layout.policy(Network::Off, "thread");
        policy.limits.open_files = Some(u64::MAX - 1);
        let output = run(&sandbox, &layout, &policy).await;
        assert_eq!(result(&output), Ok(()), "{sandbox:?}");
    }
}

#[tokio::test]
async fn the_command_is_first_in_line_when_memory_runs_out() {
    let own = || std::fs::read_to_string("/proc/self/oom_score_adj").unwrap();
    let before = own();
    for sandbox in backends() {
        let layout = Layout::new();
        let output = run(&sandbox, &layout, &layout.policy(Network::Off, "oom")).await;
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.contains("OOM 1000"), "{text} {sandbox:?}");
    }
    assert_eq!(own(), before, "the engine's own score is untouched");
}

#[tokio::test]
async fn the_command_keeps_the_name_it_was_given() {
    for sandbox in backends() {
        let layout = Layout::new();
        let link = layout.work.join("applet");
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &link).unwrap();
        let mut command = layout.command("probe");
        command.program = link.clone();
        let policy = layout.policy(Network::Off, "arg0");
        let output = run_command(&sandbox, &command, &policy).await;
        let text = String::from_utf8_lossy(&output.stdout);
        let expected = format!("ARG0 {}", path(&link));
        assert!(text.lines().any(|l| l.ends_with(&expected)), "{text}");
        assert_eq!(result(&output), Ok(()), "{sandbox:?}");
    }
}

#[tokio::test]
async fn kill_ends_the_command() {
    for sandbox in backends() {
        let layout = Layout::new();
        let policy = layout.policy(Network::Off, "hold");
        let mut child = sandbox.spawn(&layout.command("probe"), &policy).unwrap();
        child.kill().unwrap();
        let status = child.wait().await.unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }
}

#[tokio::test]
async fn a_working_directory_outside_the_write_paths_is_refused() {
    for sandbox in backends() {
        let layout = Layout::new();
        let policy = layout.policy(Network::Off, "hold");
        let mut command = layout.command("probe");
        command.cwd = layout.outside.clone();
        let refused = sandbox.spawn(&command, &policy);
        assert!(matches!(refused, Err(sandbox::SandboxError::Policy(_))));
    }
}
