// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a sandboxed command is and what it may touch. The same policy goes
//! to every backend; each enforces as much of it as its OS can and refuses
//! to spawn when it cannot enforce the file and network rules.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use capsule_core::ChildEnv;

use crate::SandboxError;

/// The program to run, by absolute path, with its arguments and working
/// directory. The working directory must sit inside a write path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
}

impl Command {
    pub fn new(program: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }
}

/// Whether the command may open sockets. Off leaves socket pairs only, so
/// a command can talk to its own children and nothing else, not even the
/// engine's Unix sockets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Network {
    #[default]
    Off,
    On,
}

/// Resource limits, each applied to the command and inherited by what it
/// starts. `None` leaves the engine's own limit in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    /// CPU time, in seconds.
    pub cpu_seconds: Option<u64>,
    /// Memory each process may hold, in bytes. On Linux this counts what
    /// it can write to privately (heap and anonymous maps), not address
    /// space it only reserves; elsewhere it is the address space.
    pub memory_bytes: Option<u64>,
    /// Largest file the command may write, in bytes.
    pub file_bytes: Option<u64>,
    /// Open file descriptors.
    pub open_files: Option<u64>,
    /// Processes and threads at once. The kernel counts them per user.
    /// With Linux namespaces the command has a user namespace of its own
    /// and the limit is set inside it, so it counts the command's own and
    /// the number is exact. Elsewhere everything the person runs counts,
    /// so it caps the total and must sit above what they already run.
    pub processes: Option<u64>,
}

/// What a sandboxed command may do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Policy {
    /// Read and execute, never write. Directories cover what is beneath.
    pub read: Vec<PathBuf>,
    /// Read, write, create and delete beneath each path.
    pub write: Vec<PathBuf>,
    pub network: Network,
    /// The whole environment. Nothing of the engine's own is inherited.
    pub env: ChildEnv,
    pub limits: Limits,
}

/// A policy with every path absolute, existing and canonical, so a symlink
/// cannot widen it and every backend sees the same paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    pub program: PathBuf,
    pub cwd: PathBuf,
}

/// What a command needs from the system to run at all: its programs and
/// libraries, the system's settings, and the null and random devices. Paths
/// this machine lacks are dropped when the policy is resolved.
///
/// On Linux, `/proc` is not among them: with no PID namespace, every other
/// process of the same user is listed there. Only system-wide files are
/// read; the backend adds the command's own `/proc/<pid>` in the child.
pub fn system_reads() -> Vec<PathBuf> {
    let paths: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/usr",
            "/bin",
            "/sbin",
            "/System",
            "/Library/Apple",
            "/private/etc",
            "/private/var/db/dyld",
            "/private/var/db/timezone",
        ]
    } else {
        &[
            "/usr",
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/etc",
            "/proc/cpuinfo",
            "/proc/meminfo",
            "/proc/stat",
            "/proc/loadavg",
            "/proc/uptime",
            "/proc/version",
            "/proc/filesystems",
            "/proc/sys",
            "/dev/zero",
            "/dev/random",
            "/dev/urandom",
        ]
    };
    paths.iter().map(PathBuf::from).collect()
}

/// Devices every command may write: the null device.
pub fn system_writes() -> Vec<PathBuf> {
    vec![PathBuf::from("/dev/null")]
}

impl Policy {
    /// Check `command` against the policy and canonicalise every path.
    /// Read paths that do not exist are dropped (a system directory one OS
    /// lacks); a missing write path, program or working directory is an
    /// error.
    pub fn resolve(&self, command: &Command) -> Result<Resolved, SandboxError> {
        let read = self
            .read
            .iter()
            .map(|p| absolute(p))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter_map(|p| p.canonicalize().ok())
            .collect();
        let write = self
            .write
            .iter()
            .map(|p| canonical(p))
            .collect::<Result<Vec<_>, _>>()?;
        let program = canonical(&command.program)?;
        let cwd = canonical(&command.cwd)?;
        if !write.iter().any(|w| cwd.starts_with(w)) {
            return Err(SandboxError::Policy(format!(
                "the working directory {} is outside every write path",
                cwd.display()
            )));
        }
        Ok(Resolved {
            read,
            write,
            program,
            cwd,
        })
    }
}

fn absolute(path: &Path) -> Result<&Path, SandboxError> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(SandboxError::Policy(format!(
            "{} is not an absolute path",
            path.display()
        )))
    }
}

fn canonical(path: &Path) -> Result<PathBuf, SandboxError> {
    absolute(path)?
        .canonicalize()
        .map_err(|e| SandboxError::Policy(format!("{}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_canonicalises_and_drops_missing_read_paths() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let program = std::env::current_exe().unwrap();
        let policy = Policy {
            read: vec![dir.path().join("missing"), dir.path().to_path_buf()],
            write: vec![work.join(".")],
            ..Policy::default()
        };
        let resolved = policy.resolve(&Command::new(&program, &work)).unwrap();
        assert_eq!(resolved.read, [dir.path().canonicalize().unwrap()]);
        assert_eq!(resolved.write, [work.canonicalize().unwrap()]);
        assert_eq!(resolved.cwd, work.canonicalize().unwrap());
    }

    #[test]
    fn no_other_process_s_proc_directory_is_read() {
        for path in system_reads() {
            assert_ne!(path, Path::new("/proc"));
            assert!(!path.starts_with("/proc/self"), "{}", path.display());
            assert!(!path.starts_with("/proc/thread-self"), "{}", path.display());
        }
    }

    #[test]
    fn resolve_refuses_relative_paths_and_a_cwd_outside_the_write_paths() {
        let dir = tempfile::tempdir().unwrap();
        let program = std::env::current_exe().unwrap();
        let relative = Policy {
            write: vec![PathBuf::from("work")],
            ..Policy::default()
        };
        let command = Command::new(&program, dir.path());
        assert!(matches!(
            relative.resolve(&command),
            Err(SandboxError::Policy(_))
        ));
        let outside = Policy {
            write: vec![dir.path().join("..").join("nowhere")],
            ..Policy::default()
        };
        assert!(outside.resolve(&command).is_err());
        let inside = Policy {
            write: vec![dir.path().to_path_buf()],
            ..Policy::default()
        };
        let elsewhere = Command::new(&program, std::env::temp_dir().join(".."));
        assert!(inside.resolve(&elsewhere).is_err());
    }
}
