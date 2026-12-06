// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The stand-in command: this test binary, run again inside the sandbox
//! with `ISONOMIC_SANDBOX_PROBE` naming one action. It prints one line,
//! `RESULT ok` or `RESULT err <errno>`, so a test reads what the sandbox
//! allowed without any installed tool.

use std::path::{Path, PathBuf};
use std::time::Duration;

use capsule_core::ChildEnv;
use sandbox::{Command, Network, Output, Policy, Sandbox};

pub const PROBE: &str = "ISONOMIC_SANDBOX_PROBE";

/// Run in the child: do the action and print its result.
pub fn act(action: &str) {
    let (verb, rest) = action.split_once(':').unwrap_or((action, ""));
    let result: std::io::Result<()> = match verb {
        "write" => std::fs::write(rest, b"x"),
        "read" => std::fs::read(rest).map(drop),
        "big" => std::fs::write(rest, vec![0u8; 1 << 20]),
        "socket" => {
            let family = match rest {
                "unix" => libc::AF_UNIX,
                "inet6" => libc::AF_INET6,
                _ => libc::AF_INET,
            };
            let fd = unsafe { libc::socket(family, libc::SOCK_STREAM, 0) };
            match fd < 0 {
                true => Err(std::io::Error::last_os_error()),
                false => {
                    unsafe { libc::close(fd) };
                    Ok(())
                }
            }
        }
        "socketpair" => {
            let mut fds = [0; 2];
            let rc =
                unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) };
            match rc < 0 {
                true => Err(std::io::Error::last_os_error()),
                false => {
                    unsafe { libc::close(fds[0]) };
                    unsafe { libc::close(fds[1]) };
                    Ok(())
                }
            }
        }
        "connect" => std::net::TcpStream::connect(rest).map(drop),
        "unshare" => match unsafe { libc::unshare(libc::CLONE_NEWUSER) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        },
        "clone_ns" => {
            let flags = (libc::CLONE_NEWUSER | libc::SIGCHLD) as libc::c_ulong;
            let pid =
                unsafe { libc::syscall(libc::SYS_clone, flags, 0usize, 0usize, 0usize, 0usize) };
            match pid {
                0 => unsafe { libc::_exit(0) },
                pid if pid < 0 => Err(std::io::Error::last_os_error()),
                pid => {
                    unsafe { libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), 0) };
                    Ok(())
                }
            }
        }
        "clone3" => match unsafe { libc::syscall(libc::SYS_clone3, 0usize, 0usize) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        },
        "setsid" => match unsafe { libc::setsid() } {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        },
        "setpgid" => match unsafe { libc::setpgid(0, 0) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        },
        // Signal 0 to the process `rest`: whether it could be signalled.
        "kill" => match unsafe { libc::kill(rest.parse().unwrap(), 0) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        },
        "thread" => std::thread::Builder::new()
            .spawn(|| ())
            .and_then(|t| t.join().map_err(|_| std::io::Error::other("join"))),
        // Map `rest` bytes of private memory, writable but never touched.
        "alloc" => {
            let map = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    rest.parse().unwrap(),
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            match map == libc::MAP_FAILED {
                true => Err(std::io::Error::last_os_error()),
                false => Ok(()),
            }
        }
        // The name the command was started by.
        "arg0" => {
            println!("ARG0 {}", std::env::args().next().unwrap());
            Ok(())
        }
        "oom" => {
            let score = std::fs::read_to_string("/proc/self/oom_score_adj").unwrap();
            println!("OOM {}", score.trim());
            Ok(())
        }
        // Leave a child holding stdout open, then exit at once.
        "background" => std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "probe", "--nocapture", "--test-threads=1"])
            .env(PROBE, "hold")
            .spawn()
            .map(drop),
        // Print more than a pipe holds, so the write returns only once the
        // engine has read part of it; then say so through the FIFO `rest`
        // and wait to be killed.
        "spew" => {
            use std::io::Write;
            let mut out = std::io::stdout();
            out.write_all(&vec![b'x'; 1 << 18]).unwrap();
            out.flush().unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .open(rest)
                .and_then(|mut fifo| fifo.write_all(b"!"))
                .unwrap();
            loop {
                std::thread::park();
            }
        }
        "env" => {
            for (name, value) in std::env::vars() {
                println!("ENV {name}={value}");
            }
            Ok(())
        }
        "hold" => loop {
            std::thread::park();
        },
        other => panic!("unknown probe {other}"),
    };
    match result {
        Ok(()) => println!("RESULT ok"),
        Err(e) => println!("RESULT err {}", e.raw_os_error().unwrap_or(-1)),
    }
}

/// A Capsule-like layout: a workspace the command may write, and a
/// sibling directory it may not touch.
pub struct Layout {
    _root: tempfile::TempDir,
    pub work: PathBuf,
    pub outside: PathBuf,
}

impl Layout {
    pub fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let outside = root.path().join("outside");
        std::fs::create_dir(&work).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret"), b"s").unwrap();
        Self {
            _root: root,
            work,
            outside,
        }
    }

    pub fn policy(&self, network: Network, action: &str) -> Policy {
        let exe = std::env::current_exe().unwrap();
        let mut read = sandbox::system_reads();
        read.push(exe.parent().unwrap().to_path_buf());
        let mut write = sandbox::system_writes();
        write.push(self.work.clone());
        Policy {
            read,
            write,
            network,
            env: ChildEnv::minimal().with(PROBE, action),
            ..Policy::default()
        }
    }

    pub fn command(&self, test: &str) -> Command {
        let exe = std::env::current_exe().unwrap();
        Command::new(exe, &self.work)
            .arg("--exact")
            .arg(test)
            .arg("--nocapture")
            .arg("--test-threads=1")
    }
}

/// Run the probe `action` under `policy` and return its output.
pub async fn run(sandbox: &dyn Sandbox, layout: &Layout, policy: &Policy) -> Output {
    run_for(sandbox, layout, policy, 64 * 1024, Duration::from_secs(120)).await
}

/// The same, with another output cap and deadline.
pub async fn run_for(
    sandbox: &dyn Sandbox,
    layout: &Layout,
    policy: &Policy,
    cap: usize,
    deadline: Duration,
) -> Output {
    let child = sandbox.spawn(&layout.command("probe"), policy).unwrap();
    child.output(cap, deadline).await.unwrap()
}

/// A FIFO at `at`, and a future that completes once something writes
/// to it: a deadline the command itself sets off, with no timer.
pub fn signal_fifo(at: &Path) -> impl std::future::Future<Output = ()> {
    let name = std::ffi::CString::new(path(at)).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    // Opened for reading and writing, so it never reads end-of-file before
    // the command opens it.
    let mut fifo = tokio::net::unix::pipe::OpenOptions::new()
        .read_write(true)
        .open_receiver(at)
        .unwrap();
    async move {
        use tokio::io::AsyncReadExt;
        let mut byte = [0u8; 1];
        fifo.read_exact(&mut byte).await.unwrap();
    }
}

/// The probe's result line: `Ok(())` or the errno.
pub fn result(output: &Output) -> Result<(), i32> {
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .find_map(|l| l.split_once("RESULT ").map(|(_, r)| r))
        .unwrap_or_else(|| {
            panic!(
                "no result: {text} / {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    let word = line.split_whitespace().collect::<Vec<_>>();
    match word.as_slice() {
        ["ok", ..] => Ok(()),
        ["err", errno, ..] => Err(errno.parse().unwrap()),
        _ => panic!("bad result: {line}"),
    }
}

pub fn path(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}
