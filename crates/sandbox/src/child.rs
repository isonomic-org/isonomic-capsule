// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A running sandboxed command: its group, its pipes, and a bounded read of
//! what it printed.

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

    /// Wait for the command to end.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait().await
    }

    /// Read stdout and stderr, keeping at most `cap` bytes of each, until
    /// the command ends or `deadline` passes; then kill its group.
    pub async fn output(mut self, cap: usize, deadline: Duration) -> io::Result<Output> {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut out_pipe = self.child.stdout.take();
        let mut err_pipe = self.child.stderr.take();
        let mut truncated = false;
        let run = async {
            let (a, b, status) = tokio::join!(
                drain(out_pipe.as_mut(), &mut stdout, cap),
                drain(err_pipe.as_mut(), &mut stderr, cap),
                self.child.wait(),
            );
            Ok::<_, io::Error>((a? || b?, status?))
        };
        let (status, timed_out) = match tokio::time::timeout(deadline, run).await {
            Ok(result) => {
                let (cut, status) = result?;
                truncated = cut;
                (Some(status), false)
            }
            Err(_) => (None, true),
        };
        // The command may have left something behind in its group, or the
        // deadline passed: end the whole group either way.
        self.kill()?;
        if timed_out {
            self.child.wait().await?;
            truncated = stdout.len() >= cap || stderr.len() >= cap;
        }
        // Reaped and its group killed: never signal that id again.
        self.group = None;
        Ok(Output {
            status,
            stdout,
            stderr,
            truncated,
            timed_out,
        })
    }
}

impl Drop for Sandboxed {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

/// Read `pipe` to its end into `into`, keeping `cap` bytes. True when some
/// were dropped.
async fn drain<R: AsyncRead + Unpin>(
    pipe: Option<&mut R>,
    into: &mut Vec<u8>,
    cap: usize,
) -> io::Result<bool> {
    let Some(pipe) = pipe else { return Ok(false) };
    let mut buf = [0u8; 8192];
    let mut cut = false;
    loop {
        let n = pipe.read(&mut buf).await?;
        if n == 0 {
            return Ok(cut);
        }
        let room = cap.saturating_sub(into.len());
        into.extend_from_slice(&buf[..n.min(room)]);
        cut |= n > room;
    }
}
