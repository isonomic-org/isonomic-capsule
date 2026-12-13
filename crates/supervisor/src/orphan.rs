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
//!
//! A pid file outlives a crash or a power loss, and after a restart of the
//! computer its pid may belong to someone else's server of the same name.
//! So a process counts only if it started no later than its pid file was
//! last written: a process that started after that is a stranger with a
//! reused pid, and is left alone.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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
        let named = named_by(path);
        let _ = std::fs::remove_file(path);
        named
    });
    let own = config.own_pid_file.as_deref().and_then(named_by);
    let now = SystemTime::now();
    let pid = [ours, own]
        .into_iter()
        .flatten()
        .find(|(pid, written)| {
            alive(*pid)
                && same_program(*pid, &config.binary_path)
                && started_by(*pid, *written, now)
        })
        .map(|(pid, _)| pid)?;
    // Its own stop signal first (fast shutdown for the database), then the
    // usual grace, then a kill.
    terminate_group(pid, config.stop_signal, config.stop_grace).await;
    Some(pid)
}

/// The pid a file names and when the file was last written.
fn named_by(path: &Path) -> Option<(u32, SystemTime)> {
    let pid = first_pid(path)?;
    let written = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
    Some((pid, written))
}

/// The process started no later than its pid file was written. A start
/// time that cannot be read counts as a stranger's, and so does a file
/// written later than `now` (the clock was set back since): its time says
/// nothing about which process wrote it.
fn started_by(pid: u32, written: SystemTime, now: SystemTime) -> bool {
    written <= now && started_at(pid).is_some_and(|started| started <= written)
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

/// When the process started, on the wall clock.
#[cfg(target_os = "macos")]
fn started_at(pid: u32) -> Option<SystemTime> {
    // SAFETY: an all-zero proc_bsdinfo is a valid value of it.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is one proc_bsdinfo, its size given.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    let since = Duration::new(info.pbi_start_tvsec, info.pbi_start_tvusec as u32 * 1000);
    SystemTime::UNIX_EPOCH.checked_add(since)
}

/// When the process started, on the wall clock: the boot time plus the
/// clock ticks from boot to its start. The boot time is in whole seconds,
/// rounded down, so this is never later than the real start.
#[cfg(not(target_os = "macos"))]
fn started_at(pid: u32) -> Option<SystemTime> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name in parentheses may hold spaces: count fields after it. The
    // start time is field 22; the state, after the name, is field 3.
    let after_name = &stat[stat.rfind(')')? + 1..];
    let ticks: u64 = after_name
        .split_whitespace()
        .nth(22 - 3)
        .and_then(|t| t.parse().ok())?;
    let boot: u64 = std::fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("btime ")?.trim().parse().ok())?;
    // SAFETY: sysconf only reads a configuration value.
    let per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
    if per_second == 0 {
        return None;
    }
    let since_boot = Duration::from_secs(ticks / per_second)
        + Duration::from_nanos(ticks % per_second * 1_000_000_000 / per_second);
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(boot) + since_boot)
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

    #[test]
    fn this_process_started_before_now_and_after_the_epoch() {
        let started = started_at(std::process::id()).expect("a start time");
        assert!(started <= SystemTime::now());
        assert!(started > SystemTime::UNIX_EPOCH);
        let now = SystemTime::now();
        assert!(started_by(std::process::id(), now, now));
        assert!(!started_by(std::process::id(), SystemTime::UNIX_EPOCH, now));
    }

    #[test]
    fn a_pid_file_written_after_now_is_stale() {
        let started = started_at(std::process::id()).expect("a start time");
        let later = started + Duration::from_secs(3600);
        assert!(started_by(std::process::id(), later, later));
        // The clock was set back: the file seems written after now.
        let now = started + Duration::from_secs(60);
        assert!(!started_by(std::process::id(), later, now));
    }
}
