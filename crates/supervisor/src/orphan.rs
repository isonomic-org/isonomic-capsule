// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Services left running by an engine that died without stopping them.
//!
//! A service runs in its own process group, so when the engine is killed
//! outright its services keep running. The next engine would then find the
//! old database holding the data directory and the old cache answering on
//! the socket. Each start therefore records the service's pid in its pid
//! file; before the next engine starts the service, it stops whatever that
//! file names, if it is still alive and still the same program. When that
//! file is gone (a cleaned run directory), the service's own pid file is
//! read instead, so two databases never share one data directory.

use std::path::{Path, PathBuf};

use crate::service::ServiceConfig;
use crate::spawn::terminate_group;

/// Note the pid of the service just spawned.
pub(crate) fn record(config: &ServiceConfig, pid: u32) {
    if let Some(path) = &config.pid_file {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Never through a link left in its place.
        let _ = capsule_core::private::write_user_only_file(path, format!("{pid}\n").as_bytes());
    }
}

/// The service was stopped on purpose: nothing is left behind.
pub(crate) fn forget(config: &ServiceConfig) {
    if let Some(path) = &config.pid_file {
        let _ = std::fs::remove_file(path);
    }
}

/// Stop what an earlier engine left running, if anything. Returns its pid.
pub(crate) async fn reap(config: &ServiceConfig) -> Option<u32> {
    let ours = config.pid_file.as_ref().and_then(|path| {
        let pid = first_pid(path);
        let _ = std::fs::remove_file(path);
        pid
    });
    let pid = [ours, config.own_pid_file.as_deref().and_then(first_pid)]
        .into_iter()
        .flatten()
        .find(|pid| alive(*pid) && same_program(*pid, &config.binary_path))?;
    // Its own stop signal first (fast shutdown for the database), then the
    // usual grace, then a kill.
    terminate_group(pid, config.stop_signal, config.stop_grace).await;
    Some(pid)
}

/// The pid on a file's first line, if it names one.
/// A link in place of the file names nothing.
fn first_pid(path: &Path) -> Option<u32> {
    capsule_core::private::read_plain_file(path)
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid > 1)
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists and is ours.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// A pid can be reused, so only a process running a program of the same
/// name counts. The name, not the path: an app that was moved still leaves
/// its own services behind.
fn same_program(pid: u32, binary: &Path) -> bool {
    match (program_of(pid), binary.file_name()) {
        (Some(running), Some(name)) => running.file_name() == Some(name),
        _ => false,
    }
}

#[cfg(target_os = "macos")]
fn program_of(pid: u32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is valid for its full length.
    let length = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
        )
    };
    if length <= 0 {
        return None;
    }
    buffer.truncate(length as usize);
    String::from_utf8(buffer).ok().map(PathBuf::from)
}

#[cfg(not(target_os = "macos"))]
fn program_of(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pid_file_is_never_written_or_read_through_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::write(&elsewhere, b"4242\n").unwrap();
        let mut config = ServiceConfig::new("vector", PathBuf::from("/bundle/vector"));
        let pid_file = tmp.path().join("run/vector.pid");
        config.pid_file = Some(pid_file.clone());
        std::fs::create_dir_all(tmp.path().join("run")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &pid_file).unwrap();

        record(&config, 77);
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"4242\n");
        assert_eq!(first_pid(&pid_file), None, "a link names no pid");

        // A plain file is written user-only and read back.
        std::fs::remove_file(&pid_file).unwrap();
        record(&config, 77);
        assert_eq!(first_pid(&pid_file), Some(77));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&pid_file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
