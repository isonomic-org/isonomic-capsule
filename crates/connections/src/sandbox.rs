// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a local tool server may touch: the system's own folders to read,
//! the folders its program belongs to (see [`crate::sandbox_reads`]) and
//! those of the files named on its command line to read, a private home
//! folder to write, and the network unless the connection says otherwise.
//! Of `/proc` it reads only the system-wide entries and its own. The
//! kernel enforces it: file-access rules and a system-call filter on
//! Linux, the system's sandbox launcher on a Mac. Where neither can be applied the server is not started; nothing
//! in the engine turns this off.

use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::record::Sandbox;
use crate::rpc::Failure;
use crate::sandbox_reads;

/// Said when this computer cannot confine a local tool server.
pub const REFUSAL: &str =
    "This computer cannot keep a local tool server away from your files, so it was not started.";

/// The device files a server may read and write.
pub const DEVICES: [&str; 5] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
];

/// The system's own folders, read by every server.
#[cfg(not(target_os = "macos"))]
pub const SYSTEM: &[&str] = &["/usr", "/lib", "/lib64", "/bin", "/sbin", "/etc", "/opt"];
/// The system's own folders, read by every server.
#[cfg(target_os = "macos")]
pub const SYSTEM: &[&str] = &[
    "/System",
    "/Library",
    "/usr",
    "/bin",
    "/sbin",
    "/opt",
    "/private/etc",
];

/// What one local tool server may touch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// The server's private home folder: its `HOME`, `TMPDIR` and working
    /// directory, and the one folder it may write.
    pub home: PathBuf,
    /// Files and folders it may read (and run programs from).
    pub read: Vec<PathBuf>,
    /// Folders it may write besides its home: only what the connection's
    /// record adds.
    pub write: Vec<PathBuf>,
    /// Whether it may use the network. Unix sockets are not the network.
    pub network: bool,
}

impl Profile {
    /// The profile of `command` run with `args` in the environment `env`,
    /// with `home` (which exists) as its private home folder.
    pub fn new(home: &Path, command: &str, args: &[String], env: &[(String, String)]) -> Self {
        let mut read: Vec<PathBuf> = SYSTEM.iter().map(PathBuf::from).collect();
        let bounds = sandbox_reads::Bounds::engine();
        let linked = sandbox_reads::linked_out(sandbox_reads::LOOKUP, &read, &bounds);
        let proc = sandbox_reads::PROC.iter().map(PathBuf::from);
        // Its program's folders, and what the person named on the command
        // line: a file's folder (the file alone where its folder is not
        // to be given), or the folder itself.
        let programs = sandbox_reads::programs(command, args, env, &bounds);
        for path in linked.into_iter().chain(proc).chain(programs) {
            if !read.contains(&path) {
                read.push(path);
            }
        }
        Self {
            home: std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf()),
            read,
            write: Vec::new(),
            network: true,
        }
    }

    /// With what the connection's record says: the network off, more to
    /// read, more to write. Only absolute paths count.
    pub fn with(mut self, record: &Sandbox) -> Self {
        self.network = record.network;
        let real = |path: &String| {
            let path = Path::new(path);
            path.is_absolute()
                .then(|| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
        };
        self.read.extend(record.read.iter().filter_map(real));
        self.write.extend(record.write.iter().filter_map(real));
        self
    }
}

/// The file `command` names, symlinks followed: itself when it is a path,
/// else the first match on the `PATH` of `env`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn resolve(command: &str, env: &[(String, String)]) -> Option<PathBuf> {
    sandbox_reads::found(command, env).map(|(_, resolved)| resolved)
}

fn refusal() -> Failure {
    Failure::failed(REFUSAL)
}

/// Whether this computer can confine a local tool server.
pub fn available() -> bool {
    #[cfg(target_os = "linux")]
    return crate::sandbox_linux::abi().is_some();
    #[cfg(target_os = "macos")]
    return Path::new(crate::sandbox_macos::LAUNCHER).exists();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    false
}

/// The command line that starts `command` with `args` confined to
/// `profile`, or the refusal where that cannot be done.
pub(crate) fn command(
    profile: &Profile,
    command: &str,
    args: &[String],
    env: &[(String, String)],
) -> Result<Command, Failure> {
    // The server starts in its private home, where a relative path names
    // nothing.
    if command.contains('/') && !Path::new(command).is_absolute() {
        return Err(Failure::failed(format!(
            "The tool server {command} did not start: give its full path"
        )));
    }
    if !available() {
        return Err(refusal());
    }
    #[cfg(target_os = "linux")]
    {
        let _ = env;
        let confined = crate::sandbox_linux::Confined::prepare(profile).ok_or_else(refusal)?;
        let mut line = Command::new(command);
        line.args(args);
        // SAFETY: `enter` makes plain system calls only (no allocation, no
        // lock), on a ruleset and a filter built here, before the start.
        unsafe {
            line.pre_exec(move || confined.enter());
        }
        Ok(line)
    }
    #[cfg(target_os = "macos")]
    {
        // The launcher reports a command it cannot find on its standard
        // error, which is dropped: found here first.
        if resolve(command, env).is_none() {
            return Err(Failure::failed(format!(
                "The tool server {command} did not start: no such command"
            )));
        }
        // The launcher applies the profile, then becomes the command: the
        // same process, so its group and how it is stopped do not change.
        let mut line = Command::new(crate::sandbox_macos::LAUNCHER);
        line.arg("-p")
            .arg(crate::sandbox_macos::text(profile))
            .arg(command)
            .args(args);
        Ok(line)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (profile, command, args, env);
        Err(refusal())
    }
}
