// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A running sandboxed command: its group, its pipes, and a bounded read of
//! what it printed.

use std::future::Future;
use std::io;
use std::process::ExitStatus;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;

/// A sandboxed command. Dropping it kills the command's whole group.
#[derive(Debug)]
pub struct Sandboxed {
    child: Child,
    /// The process group the backend put the command in, when it has one.
    group: Option<u32>,
}

/// What a command printed and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// `None` when it was killed or timed out.
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// More was printed than the cap; the rest was read and dropped.
    pub truncated: bool,
    /// The deadline passed and the group was killed.
    pub timed_out: bool,
}

impl Sandboxed {
    // Unused on Windows until its backend spawns anything.
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) fn new(child: Child, group: Option<u32>) -> Self {
        Self { child, group }
    }

    /// The command's process id, while it runs.
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// Kill the command and everything in its group, at once.
    pub fn kill(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        if let Some(group) = self.group {
            crate::unix::kill_group(group);
        }
        match self.child.start_kill() {
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok(()), // already reaped
            other => other,
        }
    }

    /// Wait for the command to end, then end what is left of its group.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.end_group();
        Ok(status)
    }

    /// Kill what is left of the group once the command is reaped, and never
    /// signal that id again: once the group is empty the kernel may reuse it.
    fn end_group(&mut self) {
        #[cfg(unix)]
        if let Some(group) = self.group.take() {
            crate::unix::kill_group(group);
        }
    }

    /// Read stdout and stderr, keeping at most `cap` bytes of each, until
    /// the command ends or `deadline` passes. Either way its whole group is
    /// killed: when the command ends, so anything it left running cannot
    /// hold the pipes open; at the deadline, with the command.
    pub async fn output(self, cap: usize, deadline: Duration) -> io::Result<Output> {
        self.output_until(cap, tokio::time::sleep(deadline)).await
    }

    /// [`Sandboxed::output`], with the deadline as a future: the command
    /// times out when `deadline` completes.
    pub async fn output_until(
        mut self,
        cap: usize,
        deadline: impl Future<Output = ()>,
    ) -> io::Result<Output> {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut out_pipe = self.child.stdout.take();
        let mut err_pipe = self.child.stderr.take();
        let (mut out_cut, mut err_cut) = (false, false);
        let mut reaped = false;
        let group = self.group;
        let child = &mut self.child;
        let run = async {
            let ended = async {
                let status = child.wait().await;
                if status.is_ok() {
                    reaped = true;
                    #[cfg(unix)]
                    if let Some(group) = group {
                        crate::unix::kill_group(group);
                    }
                }
                #[cfg(not(unix))]
                let _ = group;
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
        // Once the command is reaped its group was ended above; that id is
        // never signalled again, here or on drop.
        if reaped {
            self.group = None;
        }
        let (status, timed_out) = match finished {
            Some(status) => (Some(status?), false),
            None => (None, true),
        };
        if timed_out {
            self.kill()?;
            self.child.wait().await?;
        }
        self.end_group();
        Ok(Output {
            status,
            stdout,
            stderr,
            truncated: out_cut || err_cut,
            timed_out,
        })
    }
}

impl Drop for Sandboxed {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

/// Read `pipe` to its end into `into`, keeping `cap` bytes; `cut` turns
/// true as soon as some are dropped, so it holds even if the read is cut
/// short by the deadline.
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
