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
    let child = sandbox.spawn(&layout.command("probe"), policy).unwrap();
    child
        .output(64 * 1024, Duration::from_secs(120))
        .await
        .unwrap()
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
