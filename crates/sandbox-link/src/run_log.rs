// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The run log: one JSON line for each command an agent ran, where it ran
//! and how it ended, and one for each change of a supervised sandbox. An
//! entry is on disk before anyone is told of it, so a subscriber never sees
//! what the log lost. It keeps no output: what a command printed belongs
//! to its session, not to the log, and a command's arguments are counted,
//! not kept.
//!
//! The file is the person's own (mode 0600) and kept short: past
//! [`RUN_LOG_ROTATE_AT`] bytes it moves to `<name>.1`, replacing the one
//! before.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use capsule_core::Clock;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::mesh::{DeviceId, Placement};
use crate::supervisor::SandboxState;

/// Bytes past which the log moves aside.
pub const RUN_LOG_ROTATE_AT: u64 = 1 << 20;

/// One line of the run log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunEntry {
    Command(CommandRun),
    Sandbox(SandboxChange),
}

/// A command an agent ran, once it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRun {
    /// When it ended, in seconds since the Unix epoch.
    pub at: i64,
    pub session: String,
    /// The tool call that ran it.
    pub call: String,
    /// The program as the agent named it.
    pub program: String,
    /// How many arguments it was given.
    pub args: usize,
    /// Where it ran.
    pub placement: Placement,
    /// The device this engine ran it for, when another device asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_device: Option<DeviceId>,
    pub outcome: Outcome,
}

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Outcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i64>,
    #[serde(default)]
    pub timed_out: bool,
    /// The error code, when it failed or was stopped
    /// (`sandbox.workspace_full`, `sandbox.spawn`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A supervised sandbox's new state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxChange {
    pub at: i64,
    pub owner: String,
    #[serde(flatten)]
    pub state: SandboxState,
}

/// The run log of one Capsule.
pub struct RunLog {
    path: PathBuf,
    clock: Arc<dyn Clock>,
    rotate_at: u64,
    /// Held across the write and the publish, so subscribers see entries
    /// in the order the file has them.
    write: Mutex<()>,
    tx: broadcast::Sender<RunEntry>,
}

impl std::fmt::Debug for RunLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunLog").field("path", &self.path).finish()
    }
}

impl RunLog {
    /// The log at `path`, its folder made if missing. Time comes from
    /// `clock`.
    pub fn open(path: PathBuf, clock: Arc<dyn Clock>) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let (tx, _) = broadcast::channel(256);
        Ok(Self {
            path,
            clock,
            rotate_at: RUN_LOG_ROTATE_AT,
            write: Mutex::new(()),
            tx,
        })
    }

    /// The same, moving aside past `bytes` instead.
    pub fn with_rotate_at(self, bytes: u64) -> Self {
        Self {
            rotate_at: bytes,
            ..self
        }
    }

    /// Now, by the log's clock.
    pub fn now(&self) -> i64 {
        self.clock.now_unix()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Entries from now on, each once it is on disk.
    pub fn subscribe(&self) -> broadcast::Receiver<RunEntry> {
        self.tx.subscribe()
    }

    /// Write `entry`, then tell the subscribers. An entry that could not be
    /// written is told to no one. It touches the disk: on the runtime, call
    /// it on a blocking thread.
    pub fn append(&self, entry: RunEntry) -> io::Result<()> {
        let mut line = serde_json::to_vec(&entry).map_err(io::Error::other)?;
        line.push(b'\n');
        let _order = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let size = std::fs::metadata(&self.path).map_or(0, |m| m.len());
        if size > 0 && size + line.len() as u64 > self.rotate_at {
            std::fs::rename(&self.path, self.previous())?;
        }
        let mut file = open_append(&self.path)?;
        file.write_all(&line)?;
        file.sync_data()?;
        // No subscriber is not an error.
        let _ = self.tx.send(entry);
        Ok(())
    }

    /// Every entry kept, oldest first: the moved-aside file, then this one.
    /// A line that cannot be read (cut short by a crash) is passed over.
    pub fn entries(&self) -> io::Result<Vec<RunEntry>> {
        let mut all = Vec::new();
        for path in [self.previous(), self.path.clone()] {
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for line in BufReader::new(file).lines() {
                if let Ok(entry) = serde_json::from_str(&line?) {
                    all.push(entry);
                }
            }
        }
        Ok(all)
    }

    fn previous(&self) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".1");
        self.path.with_file_name(name)
    }
}

fn open_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

#[cfg(test)]
#[path = "run_log_tests.rs"]
mod tests;
