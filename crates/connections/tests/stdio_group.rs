// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A local tool server leaves nothing running once it is let go of, and
//! one that sends a line too long is stopped. Stand-in scripts: one starts
//! a helper in the background, as a launcher that forks the real server
//! does, and the helper holds the only writer of a named pipe the test
//! reads, so the pipe ends exactly when the helper does. Another never
//! reads its input, which a helper in a group of its own also holds.

use std::ffi::CString;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use connections::rpc::{Failure, Transport};
use connections::stdio::{StdioServer, MAX_LINE};
use serde_json::json;

const FORKS: &str = r#"#!/bin/sh
sleep 1000 > "$ISONOMIC_PIPE" &
echo $! > "$ISONOMIC_PIPE.pid"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
done
"#;

/// A line one byte over the most, with no newline, then the output kept
/// open.
fn too_long() -> String {
    format!(
        "#!/bin/sh\nhead -c {} /dev/zero | tr '\\000' a\nexec sleep 1000\n",
        MAX_LINE + 1
    )
}

fn pipe(dir: &Path) -> PathBuf {
    let path = dir.join("helper.pipe");
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: a plain system call on a path the test owns.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    path
}

fn start(dir: &Path, script: &str, pipe: &Path) -> StdioServer {
    let path = dir.join("stand-in.sh");
    test_support::write_executable(&path, script);
    let env = [
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("ISONOMIC_PIPE".to_string(), pipe.display().to_string()),
    ];
    StdioServer::start(&path.display().to_string(), &[], &env).unwrap()
}

/// Read the pipe to its end: once every writer, the helper, is gone. A
/// helper left running keeps this waiting: the failure, after a generous
/// bound, with the helper then stopped so the test can end.
async fn helper_gone(reader: tokio::task::JoinHandle<()>, pipe: &Path) {
    if let Ok(done) = tokio::time::timeout(Duration::from_secs(30), reader).await {
        return done.unwrap();
    }
    let pid = std::fs::read_to_string(pipe.with_extension("pipe.pid")).unwrap();
    let pid: libc::pid_t = pid.trim().parse().unwrap();
    // SAFETY: a plain system call on the helper this test's script started.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    panic!("the server's helper is still running");
}

fn read_to_end(pipe: PathBuf) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        // Opening waits for the helper to open its end.
        let mut file = std::fs::File::open(pipe).unwrap();
        let _ = file.read_to_end(&mut Vec::new());
    })
}

async fn answers(server: &StdioServer) {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    server.request(request).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_server_stops_what_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = pipe(dir.path());
    let server = start(dir.path(), FORKS, &pipe);
    let reader = read_to_end(pipe.clone());
    answers(&server).await;
    server.close().await;
    helper_gone(reader, &pipe).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_server_stops_what_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = pipe(dir.path());
    let server = start(dir.path(), FORKS, &pipe);
    let reader = read_to_end(pipe.clone());
    answers(&server).await;
    drop(server);
    helper_gone(reader, &pipe).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_too_long_stops_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("unused");
    let server = start(dir.path(), &too_long(), &pipe);
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    // Answered at once that the server stopped, not after the answer
    // timeout.
    let answered = tokio::time::timeout(Duration::from_secs(30), server.request(request));
    let failure = answered.await.expect("the request was left waiting");
    assert_eq!(
        failure.unwrap_err(),
        Failure::Failed("The tool server stopped.".into())
    );
    server.close().await;
}

/// A server that never reads its input, with a helper that leaves its
/// group (job control gives it one of its own) still holding that input.
/// The helper's number goes on the named pipe once it has left.
const LEAVES_INPUT_FULL: &str = r#"#!/bin/sh
echo $$ > "$ISONOMIC_PIPE.group"
set -m
sleep 1000 <&0 > /dev/null &
echo $! > "$ISONOMIC_PIPE"
exec sleep 1000
"#;

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_server_does_not_wait_on_a_write_to_a_full_input() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = pipe(dir.path());
    let server = start(dir.path(), LEAVES_INPUT_FULL, &pipe);
    let ready = pipe.clone();
    let helper = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let file = std::fs::File::open(ready).unwrap();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(file), &mut line).unwrap();
        line.trim().parse::<libc::pid_t>().unwrap()
    })
    .await
    .unwrap();
    // A request larger than any pipe holds: polled once, its write has
    // filled the input and waits, holding it.
    let big = "a".repeat(4 << 20);
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"a": big}});
    let mut request = std::pin::pin!(server.request(request));
    assert!(futures_util::FutureExt::now_or_never(request.as_mut()).is_none());
    let closed = tokio::time::timeout(Duration::from_secs(30), server.close()).await;
    let failed = tokio::time::timeout(Duration::from_secs(30), request).await;
    // SAFETY: a plain system call on the helper this test's script started.
    unsafe { libc::kill(helper, libc::SIGKILL) };
    closed.expect("closing waited on the write");
    let failed = failed.expect("the write was left waiting");
    assert_eq!(
        failed.unwrap_err(),
        Failure::Failed("The tool server stopped.".into())
    );
    let group = std::fs::read_to_string(pipe.with_extension("pipe.group")).unwrap();
    let group: libc::pid_t = group.trim().parse().unwrap();
    // SAFETY: a signal-less check on the group the server led.
    assert_eq!(
        unsafe { libc::kill(-group, 0) },
        -1,
        "the group is still running"
    );
}
