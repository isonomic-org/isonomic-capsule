// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests for the log pump: output that is not UTF-8, and a read that
//! fails. Included from `service.rs`; the stand-ins are those of the other
//! test files. The pump is fed by the test, and a wait is for the line or
//! the read itself: no timer decides anything.

use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::oneshot;

use super::recovery_tests::{config, Gate};
use super::retry_tests::until;
use super::tests::write_script;
use super::*;
use crate::spawn::spawn_log_pump;

async fn logged(logs: &LogSink, what: &str) {
    until(what, async || {
        logs.last_lines().iter().any(|l| l.contains(what))
    })
    .await;
}

async fn pumped(output: &[u8]) -> Vec<String> {
    let logs = Arc::new(LogSink::memory_only());
    let reader = std::io::Cursor::new([output, b"the end\n"].concat());
    spawn_log_pump(Arc::clone(&logs), reader, "stdout");
    logged(&logs, "the end").await;
    logs.last_lines()
}

#[tokio::test]
async fn output_that_is_not_utf8_does_not_stop_the_log_pump() {
    let lines = pumped(b"first\n\xff\xfe broken \xc3\nwindows\r\nlast").await;
    assert_eq!(
        lines,
        [
            "[stdout] first",
            "[stdout] \u{fffd}\u{fffd} broken \u{fffd}",
            "[stdout] windows",
            "[stdout] lastthe end",
        ]
    );
}

#[tokio::test]
async fn a_line_over_the_cap_is_cut_and_the_next_line_is_whole() {
    let long = vec![b'x'; 3 * crate::spawn::LINE_CAP];
    let exact = vec![b'y'; crate::spawn::LINE_CAP - 1];
    let output = [&long[..], b"\n", &exact[..], b"\nnext\n"].concat();
    let lines = pumped(&output).await;
    let cut = format!("[stdout] {} [line cut]", "x".repeat(crate::spawn::LINE_CAP));
    let whole = format!("[stdout] {}", "y".repeat(crate::spawn::LINE_CAP - 1));
    assert_eq!(
        lines,
        [
            cut,
            whole,
            "[stdout] next".into(),
            "[stdout] the end".into()
        ]
    );
}

/// A child's output as the test scripts it: each read gives the next
/// piece, or fails. The end of the script is the end of the output, and
/// reading it says so once.
struct Scripted {
    reads: VecDeque<std::io::Result<&'static [u8]>>,
    read_to_the_end: Option<oneshot::Sender<()>>,
}

impl AsyncRead for Scripted {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.reads.pop_front() {
            Some(Ok(piece)) => buf.put_slice(piece),
            Some(Err(error)) => return Poll::Ready(Err(error)),
            None => {
                if let Some(end) = self.read_to_the_end.take() {
                    let _ = end.send(());
                }
            }
        }
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn a_read_error_is_logged_and_the_output_is_still_drained() {
    let (read_to_the_end, drained) = oneshot::channel();
    let reader = Scripted {
        reads: VecDeque::from([
            Ok(&b"before\nhalf a li"[..]),
            Err(std::io::Error::other("the pipe broke")),
            Ok(&b"after one\n"[..]),
            Ok(&b"after two\n"[..]),
        ]),
        read_to_the_end: Some(read_to_the_end),
    };
    let logs = Arc::new(LogSink::memory_only());
    spawn_log_pump(Arc::clone(&logs), reader, "stderr");

    // Everything after the error is read, to the end: the child is never
    // left writing into a full or closed pipe.
    let drained = tokio::time::timeout(Duration::from_secs(60), drained).await;
    drained
        .expect("the pump stopped reading after the error")
        .unwrap();
    // The error is said once, after what was whole before it. What comes
    // after is drained, not logged.
    assert_eq!(
        logs.last_lines(),
        [
            "[stderr] before",
            "[stderr] log capture stopped: the pipe broke",
        ]
    );
}

#[tokio::test]
async fn a_second_read_error_ends_the_drain_quietly() {
    let (read_to_the_end, drained) = oneshot::channel();
    let reader = Scripted {
        reads: VecDeque::from([
            Err(std::io::Error::other("the pipe broke")),
            Ok(&b"after\n"[..]),
            Err(std::io::Error::other("and again")),
            Ok(&b"never read\n"[..]),
        ]),
        read_to_the_end: Some(read_to_the_end),
    };
    let logs = Arc::new(LogSink::memory_only());
    spawn_log_pump(Arc::clone(&logs), reader, "stdout");

    // The pump ended at the second error: the reader is dropped unread.
    let dropped = tokio::time::timeout(Duration::from_secs(60), drained).await;
    dropped
        .expect("the pump went on after the second error")
        .unwrap_err();
    assert_eq!(
        logs.last_lines(),
        ["[stdout] log capture stopped: the pipe broke"]
    );
}

/// The whole path: a service that writes bytes that are not text keeps its
/// output pipe, so what it writes afterwards still arrives.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_writing_binary_output_keeps_being_logged() {
    let dir = tempfile::tempdir().unwrap();
    // The service waits for the test's word on a fifo before it goes on.
    let word = dir.path().join("go");
    let path = std::ffi::CString::new(word.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let body = format!(
        "#!/bin/sh\nprintf '\\377\\376\\n'\nread word < {}\n\
         echo still-here\nexec sleep 3600\n",
        word.display()
    );
    let bin = write_script(dir.path(), "binary-output", &body);
    let gate = Gate::opened().await;
    let sup = ServiceSupervisor::new(config(bin, &gate), None);
    sup.start().await.unwrap();

    logged(&sup.shared.logs, "\u{fffd}\u{fffd}").await;
    // Opening the fifo waits for the service to read it.
    tokio::fs::write(&word, b"go\n").await.unwrap();
    logged(&sup.shared.logs, "still-here").await;
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.restart_total(), 0);
    sup.stop().await;
}
