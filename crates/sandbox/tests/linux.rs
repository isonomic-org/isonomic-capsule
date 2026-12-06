// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Linux backend against the real kernel, with this binary as the
//! command (see `support`). Each check runs with namespaces, when the
//! kernel allows them, and without, as on a kernel that forbids them.

#![cfg(target_os = "linux")]

mod support;

use std::os::unix::process::ExitStatusExt;
use std::time::Duration;

use sandbox::linux::LinuxSandbox;
use sandbox::{Limits, Network, Sandbox};
use support::{path, result, run, run_for, signal_fifo, Layout, PROBE};

/// Not a test: the command's side of every test below.
#[test]
fn probe() {
    if let Ok(action) = std::env::var(PROBE) {
        support::act(&action);
    }
}

/// The backend in each form this kernel supports. Empty, with a note, when
/// Landlock is off: the backend refuses to run anything then.
fn backends() -> Vec<LinuxSandbox> {
    match LinuxSandbox::probe() {
        Ok(full) => {
            let mut all = vec![full.without_namespaces()];
            if full.namespaces() {
                all.push(full);
            } else {
                eprintln!("namespaces unavailable here: testing without them only");
            }
            all
        }
        Err(e) => {
            eprintln!("skipped: {e}");
            Vec::new()
        }
    }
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
async fn with_the_network_off_no_network_socket_opens() {
    // A listener on loopback, in this process: the only network here.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    for sandbox in backends() {
        let layout = Layout::new();
        for family in ["inet", "inet6", "unix"] {
            let action = format!("socket:{family}");
            let denied = probe_result(&sandbox, &layout, Network::Off, &action).await;
            assert_eq!(denied, Err(libc::EACCES), "{family} {sandbox:?}");
        }
        let action = format!("connect:{address}");
        assert!(probe_result(&sandbox, &layout, Network::Off, &action)
            .await
            .is_err());
        // Socket pairs, to its own children, still work.
        let pair = probe_result(&sandbox, &layout, Network::Off, "socketpair").await;
        assert_eq!(pair, Ok(()));
    }
}

#[tokio::test]
async fn with_the_network_on_loopback_is_reachable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    for sandbox in backends() {
        let layout = Layout::new();
        let action = format!("connect:{address}");
        assert_eq!(
            probe_result(&sandbox, &layout, Network::On, &action).await,
            Ok(())
        );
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
async fn signals_to_the_engine_are_refused_when_the_backend_says_so() {
    let engine = std::process::id();
    for sandbox in backends() {
        let layout = Layout::new();
        let action = format!("kill:{engine}");
        let signalled = probe_result(&sandbox, &layout, Network::On, &action).await;
        match sandbox.confines_signals() {
            true => assert_eq!(signalled, Err(libc::EPERM), "{sandbox:?}"),
            false => {
                eprintln!("Landlock ABI {}: signals not confined", sandbox.abi());
                assert_eq!(signalled, Ok(()), "{sandbox:?}");
            }
        }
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
        // The deadline only stops a broken build from hanging; a passing
        // run never reaches it.
        let output = run_for(&sandbox, &layout, &policy, 4096, Duration::from_secs(120)).await;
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
        let status = output.status.unwrap();
        assert_eq!(status.signal(), Some(libc::SIGXFSZ), "{output:?}");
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

#[tokio::test]
async fn the_process_limit_stops_new_threads_and_processes() {
    for sandbox in backends() {
        let layout = Layout::new();
        let mut policy = layout.policy(Network::Off, "thread");
        // The command itself is one, in a user namespace or out of it.
        policy.limits.processes = Some(1);
        let output = run(&sandbox, &layout, &policy).await;
        match unsafe { libc::geteuid() } {
            // The kernel exempts root from this limit.
            0 => eprintln!("root: the process limit is not enforced"),
            _ => assert_eq!(result(&output), Err(libc::EAGAIN), "{sandbox:?}"),
        }
    }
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
        let child = sandbox.spawn(&command, &policy).unwrap();
        let output = child.output(4096, Duration::from_secs(120)).await.unwrap();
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
