// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Process plumbing for one service: allocate where it listens, render its
//! arguments and config files, spawn it in its own process group with an
//! allow-listed environment, pump its output into the log sink, and signal or
//! kill the group.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Child;
use tokio::time::Instant;

use crate::endpoint::Endpoint;
use crate::logsink::LogSink;
use crate::service::{ServiceConfig, Shared, StopSignal};

pub(crate) fn kill_group_now(pgid: u32) {
    #[cfg(unix)]
    if pgid != 0 {
        unsafe {
            libc::kill(-(pgid as libc::pid_t), libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = pgid;
}

#[cfg(unix)]
pub(crate) async fn terminate_group(pid: u32, signal: StopSignal, grace: Duration) {
    if pid == 0 {
        return;
    }
    unsafe {
        libc::kill(-(pid as libc::pid_t), signal.as_libc());
    }
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
            // The leader is gone, but helpers it forked may still be in
            // its group: they go too.
            if unsafe { libc::kill(-(pid as libc::pid_t), 0) } == 0 {
                unsafe {
                    libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
                }
            }
            return;
        }
    }
    unsafe {
        libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
    }
}

#[cfg(not(unix))]
pub(crate) async fn terminate_group(_pid: u32, _signal: StopSignal, _grace: Duration) {}

/// A configured socket wins; otherwise a loopback port, ephemeral unless pinned.
pub(crate) fn alloc_endpoint(config: &ServiceConfig) -> std::io::Result<Endpoint> {
    match &config.socket {
        Some(socket) => {
            if let Some(dir) = socket.parent() {
                std::fs::create_dir_all(dir)?;
            }
            Ok(Endpoint::Unix(socket.clone()))
        }
        None => alloc_addr(config.port).map(Endpoint::Tcp),
    }
}

pub(crate) fn alloc_addr(port: Option<u16>) -> std::io::Result<SocketAddr> {
    let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    match port {
        Some(p) => Ok(SocketAddr::new(ip, p)),
        None => {
            let listener = std::net::TcpListener::bind((ip, 0))?;
            let addr = listener.local_addr()?;
            drop(listener);
            Ok(addr)
        }
    }
}

/// Substitute the placeholders in a template string. A placeholder that does
/// not apply to the endpoint kind (a port on a socket, a socket on a port)
/// becomes empty.
pub(crate) fn substitute(template: &str, addr: &Endpoint, data_dir: &str) -> String {
    let (port, host, socket, socket_dir) = match addr {
        Endpoint::Tcp(tcp) => (
            tcp.port().to_string(),
            tcp.ip().to_string(),
            String::new(),
            String::new(),
        ),
        Endpoint::Unix(path) => (
            String::new(),
            String::new(),
            path.display().to_string(),
            path.parent()
                .map(|d| d.display().to_string())
                .unwrap_or_default(),
        ),
    };
    template
        .replace("{port}", &port)
        .replace("{host}", &host)
        .replace("{socket_dir}", &socket_dir)
        .replace("{socket}", &socket)
        .replace("{data_dir}", data_dir)
}

pub(crate) fn data_dir_str(config: &ServiceConfig) -> String {
    config
        .data_dir
        .as_ref()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|| ".".to_string())
}

pub(crate) fn resolve_args(config: &ServiceConfig, addr: &Endpoint) -> Vec<String> {
    let data_dir = data_dir_str(config);
    config
        .args
        .iter()
        .map(|arg| substitute(arg, addr, &data_dir))
        .collect()
}

/// Render every config file from its template and write it before launch.
pub(crate) fn render_config_files(config: &ServiceConfig, addr: &Endpoint) -> std::io::Result<()> {
    let data_dir = data_dir_str(config);
    for file in &config.config_files {
        if let Some(parent) = file.dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&file.dest, substitute(&file.template, addr, &data_dir))?;
    }
    Ok(())
}

pub(crate) fn spawn_child(shared: &Arc<Shared>, addr: &Endpoint) -> std::io::Result<(Child, u32)> {
    let config = &shared.config;
    render_config_files(config, addr)?;
    let mut cmd = std::process::Command::new(&config.binary_path);
    // Allow-list only: clear whatever the engine inherited from the user's
    // shell (database, loader and locale variables included), then set the
    // variables this service declares.
    cmd.args(resolve_args(config, addr))
        .env_clear()
        .envs(config.env.vars())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // In its own data folder, never the engine's working directory: a
    // service may write files where it starts.
    if let Some(data_dir) = &config.data_dir {
        cmd.current_dir(data_dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group so teardown can signal the whole tree.
        cmd.process_group(0);
    }
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let pid = child.id().unwrap_or(0);
    crate::orphan::record(config, pid);
    // Replacing an earlier child's guardian stands it down.
    let guardian = crate::guardian::Guardian::watch(pid, config.stop_signal, config.stop_grace);
    match guardian {
        Ok(guardian) => *shared.guardian.lock().unwrap_or_else(|p| p.into_inner()) = Some(guardian),
        Err(error) => shared.logs.append(&format!(
            "no guardian for {} (pid {pid}): {error}",
            config.name
        )),
    }
    if let Some(stdout) = child.stdout.take() {
        spawn_log_pump(Arc::clone(&shared.logs), stdout, "stdout");
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_log_pump(Arc::clone(&shared.logs), stderr, "stderr");
    }
    shared
        .logs
        .append(&format!("spawned {} (pid {pid}) on {addr}", config.name));
    Ok((child, pid))
}

/// The longest line the log keeps of a child's output; the rest of a
/// longer line is dropped, so output without newlines cannot grow the
/// engine's memory.
pub(crate) const LINE_CAP: usize = 16 * 1024;

/// Copy a child's output into the log sink, line by line, until it closes
/// the pipe. Bytes that are not UTF-8 are replaced, never fatal: a pump that
/// stopped there would close the pipe, and the child's next write would end
/// it with SIGPIPE. A line over [`LINE_CAP`] is cut there.
pub(crate) fn spawn_log_pump<R>(logs: Arc<LogSink>, reader: R, label: &'static str)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            line.clear();
            match read_capped_line(&mut reader, &mut line).await {
                Ok(None) => break,
                Ok(Some(cut)) => {
                    if line.last() == Some(&b'\n') {
                        line.pop();
                        if line.last() == Some(&b'\r') {
                            line.pop();
                        }
                    }
                    let text = String::from_utf8_lossy(&line);
                    let rest = if cut { " [line cut]" } else { "" };
                    logs.append(&format!("[{label}] {text}{rest}"));
                }
                Err(error) => {
                    // Say so: a pump that dies silently looks like a quiet
                    // service. Then keep the pipe drained for as long as it
                    // can be read, so the child is not stopped by a full or
                    // closed pipe.
                    logs.append(&format!("[{label}] log capture stopped: {error}"));
                    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
                    break;
                }
            }
        }
    });
}

/// Read one line of at most [`LINE_CAP`] bytes into `line`, then skip what
/// is left of it. `None` at the end of the output, otherwise whether the
/// line was cut.
async fn read_capped_line<R>(reader: &mut R, line: &mut Vec<u8>) -> std::io::Result<Option<bool>>
where
    R: AsyncBufRead + Unpin,
{
    let read = (&mut *reader)
        .take(LINE_CAP as u64)
        .read_until(b'\n', line)
        .await?;
    if read == 0 {
        return Ok(None);
    }
    if read < LINE_CAP || line.last() == Some(&b'\n') {
        return Ok(Some(false));
    }
    let mut skipped = 0;
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            break;
        }
        match buffer.iter().position(|b| *b == b'\n') {
            Some(end) => {
                reader.consume(end + 1);
                skipped += end;
                break;
            }
            None => {
                let all = buffer.len();
                reader.consume(all);
                skipped += all;
            }
        }
    }
    Ok(Some(skipped > 0))
}
