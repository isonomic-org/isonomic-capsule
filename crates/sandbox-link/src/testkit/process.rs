// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A command as a plain process: the policy's environment and working
//! directory, its own process group, stdin closed, the output bounded. It
//! enforces none of the policy's paths, network or limits. For tests only.

use std::io;
use std::process::Stdio;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;

use crate::contract::{BoxFuture, Exit, Output, Running, Sandbox, SandboxError};
use crate::policy::{Command, Policy};

/// Runs commands as plain processes and says it holds them, so the engine
/// offers commands through it. For tests only.
#[derive(Debug, Default)]
pub struct PlainProcess;

impl Sandbox for PlainProcess {
    fn name(&self) -> &'static str {
        "plain process (tests only)"
    }

    fn spawn(&self, command: &Command, policy: &Policy) -> Result<Box<dyn Running>, SandboxError> {
        let resolved = policy.resolve(command)?;
        let mut child = tokio::process::Command::new(&resolved.program);
        child
            .args(&command.args)
            .current_dir(&resolved.cwd)
            .env_clear()
            .envs(policy.env.vars())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let child = child.spawn()?;
        let group = child.id();
        Ok(Box::new(Plain { child, group }))
    }

    fn confines_signals(&self) -> bool {
        true
    }

    fn holds_the_group(&self) -> bool {
        true
    }
}

/// A plain process and its group.
struct Plain {
    child: Child,
    /// Its process group, until the command is reaped and the group ended.
    group: Option<u32>,
}

impl Plain {
    fn end_group(&mut self) {
        if let Some(group) = self.group.take() {
            kill_group(group);
        }
    }
}

impl Drop for Plain {
    fn drop(&mut self) {
        self.end_group();
        let _ = self.child.start_kill();
    }
}

fn kill_group(group: u32) {
    if let Ok(group) = libc::pid_t::try_from(group) {
        // SAFETY: a plain system call on a group this process made.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
}

impl Running for Plain {
    fn output_until<'a>(
        mut self: Box<Self>,
        cap: usize,
        deadline: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, io::Result<Output>> {
        Box::pin(async move {
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            let mut out_pipe = self.child.stdout.take();
            let mut err_pipe = self.child.stderr.take();
            let (mut out_cut, mut err_cut) = (false, false);
            let group = self.group;
            let child = &mut self.child;
            let mut reaped = false;
            let run = async {
                let ended = async {
                    let status = child.wait().await;
                    if status.is_ok() {
                        reaped = true;
                        if let Some(group) = group {
                            kill_group(group);
                        }
                    }
                    status
                };
                let (a, b, status) = tokio::join!(
                    drain(out_pipe.as_mut(), &mut stdout, cap, &mut out_cut),
                    drain(err_pipe.as_mut(), &mut stderr, cap, &mut err_cut),
                    ended,
                );
                a?;
                b?;
                status
            };
            let finished = tokio::select! {
                status = run => Some(status),
                () = deadline => None,
            };
            if reaped {
                self.group = None;
            }
            let (status, timed_out) = match finished {
                Some(status) => (Exit::of(status?), false),
                None => {
                    self.end_group();
                    let _ = self.child.start_kill();
                    self.child.wait().await?;
                    (None, true)
                }
            };
            self.end_group();
            Ok(Output {
                status,
                stdout,
                stderr,
                truncated: out_cut || err_cut,
                timed_out,
            })
        })
    }
}

/// Read `pipe` to its end into `into`, keeping `cap` bytes.
async fn drain<R: AsyncRead + Unpin>(
    pipe: Option<&mut R>,
    into: &mut Vec<u8>,
    cap: usize,
    cut: &mut bool,
) -> io::Result<()> {
    let Some(pipe) = pipe else { return Ok(()) };
    let mut buf = [0u8; 8192];
    loop {
        let n = pipe.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        let room = cap.saturating_sub(into.len());
        into.extend_from_slice(&buf[..n.min(room)]);
        *cut |= n > room;
    }
}
