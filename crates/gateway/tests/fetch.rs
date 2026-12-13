// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A model file's fetch through what a first download meets: a quit, a
//! dropped connection, a silent one, a server that ignores ranges, a
//! corrupt leftover. The file comes from a loopback server in the test;
//! the stall wait is ended on demand, so no test waits on a timer.

use std::path::Path;
use std::sync::{Arc, Mutex};

use gateway::fetch::{fetch, part_path, FetchError, Stall};
use isonomic_model_library::ModelSpec;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

const LEN: usize = 200_000;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Honour ranges and send everything.
    Whole,
    /// Answer every request with the whole file, ranges or not.
    IgnoreRange,
    /// Send the first half of the file, then close the connection.
    CutAtHalf,
    /// Send the first half of the file, then go silent.
    SilentAtHalf,
    /// Announce and send a file longer than the model.
    Longer,
    /// Send a file longer than the model with no length announced, then
    /// close the connection.
    LongerUnannounced,
    /// Read the request and never answer it.
    NeverAnswers,
    /// Honour ranges, and send a file of the model's size whose bytes are
    /// not the model's.
    Wrong,
    /// As `Wrong`, answering every request with that whole file.
    WrongIgnoreRange,
}

/// How much longer the `Longer` modes' file is.
const EXTRA: usize = 4096;

struct Server {
    port: u16,
    mode: Arc<Mutex<Mode>>,
    /// The `Range` header of each request, if any.
    ranges: Arc<Mutex<Vec<Option<String>>>>,
}

fn body() -> Vec<u8> {
    (0..LEN).map(|i| (i % 251) as u8).collect()
}

fn spec(port: u16) -> ModelSpec {
    ModelSpec {
        file_name: "model.gguf".into(),
        url: format!("http://127.0.0.1:{port}/model.gguf"),
        sha256_hex: Sha256::digest(body())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        size_bytes: LEN as u64,
    }
}

async fn server(mode: Mode) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mode = Arc::new(Mutex::new(mode));
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let (m, r) = (Arc::clone(&mode), Arc::clone(&ranges));
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mode = *m.lock().unwrap();
            let ranges = Arc::clone(&r);
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&request).to_lowercase();
                let range = text
                    .lines()
                    .find_map(|l| l.strip_prefix("range: bytes="))
                    .map(|r| r.trim_end_matches('-').trim().to_string());
                ranges.lock().unwrap().push(range.clone());
                if mode == Mode::NeverAnswers {
                    std::future::pending::<()>().await;
                }
                let start = match (mode, &range) {
                    (Mode::IgnoreRange | Mode::WrongIgnoreRange, _) | (_, None) => 0,
                    (_, Some(r)) => r.parse::<usize>().unwrap(),
                };
                let mut body = body();
                if matches!(mode, Mode::Wrong | Mode::WrongIgnoreRange) {
                    body.fill(3);
                }
                if matches!(mode, Mode::Longer | Mode::LongerUnannounced) {
                    body.extend(std::iter::repeat_n(7u8, EXTRA));
                }
                let len = body.len();
                let head = if mode == Mode::LongerUnannounced {
                    "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_string()
                } else if start == 0 {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n")
                } else {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\n\
                         Content-Range: bytes {start}-{}/{LEN}\r\n\r\n",
                        LEN - start,
                        LEN - 1
                    )
                };
                let _ = socket.write_all(head.as_bytes()).await;
                let end = match mode {
                    Mode::CutAtHalf | Mode::SilentAtHalf => LEN / 2,
                    _ => len,
                };
                let _ = socket.write_all(&body[start..end.max(start)]).await;
                let _ = socket.flush().await;
                if mode == Mode::SilentAtHalf {
                    std::future::pending::<()>().await;
                }
            });
        }
    });
    Server { port, mode, ranges }
}

/// A stall wait that ends only when the test says so.
fn stall_on(notify: &Arc<Notify>) -> Stall {
    let notify = Arc::clone(notify);
    Arc::new(move || {
        let notify = Arc::clone(&notify);
        Box::pin(async move {
            test_support::bound::within("the test to end the stall", notify.notified()).await
        })
    })
}

fn never() -> Stall {
    Arc::new(|| Box::pin(std::future::pending()))
}

async fn get(server: &Server, dir: &Path, stall: &Stall) -> Result<std::path::PathBuf, FetchError> {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut seen = |_: u64, _: Option<u64>| {};
    let spec = spec(server.port);
    let fetched = fetch(&client, &spec, dir, stall, &mut seen);
    test_support::bound::within("the fetch to end", fetched).await
}

fn installed(dir: &Path) -> bool {
    std::fs::read(dir.join("model.gguf")).is_ok_and(|b| b == body())
}

fn part(dir: &Path, port: u16) -> Option<usize> {
    std::fs::metadata(part_path(dir, &spec(port)))
        .ok()
        .map(|m| m.len() as usize)
}

#[tokio::test]
async fn a_whole_fetch_installs_and_leaves_no_part() {
    let server = server(Mode::Whole).await;
    let dir = tempfile::tempdir().unwrap();
    get(&server, dir.path(), &never()).await.unwrap();
    assert!(installed(dir.path()));
    assert_eq!(part(dir.path(), server.port), None);
}

#[tokio::test]
async fn a_dropped_connection_keeps_its_part_and_the_next_fetch_continues_it() {
    let server = server(Mode::CutAtHalf).await;
    let dir = tempfile::tempdir().unwrap();
    let cut = get(&server, dir.path(), &never()).await;
    assert!(cut.is_err(), "{cut:?}");
    assert!(!installed(dir.path()), "a half file counted as installed");
    assert_eq!(part(dir.path(), server.port), Some(LEN / 2));

    *server.mode.lock().unwrap() = Mode::Whole;
    get(&server, dir.path(), &never()).await.unwrap();
    assert!(installed(dir.path()));
    let ranges = server.ranges.lock().unwrap().clone();
    assert_eq!(ranges, [None, Some((LEN / 2).to_string())]);
}

#[tokio::test]
async fn a_silent_connection_fails_as_stalled_and_resumes_later() {
    let server = server(Mode::SilentAtHalf).await;
    let dir = tempfile::tempdir().unwrap();
    let notify = Arc::new(Notify::new());
    let stall = stall_on(&notify);
    let path = dir.path().to_path_buf();
    let port = server.port;
    let silent = tokio::spawn(async move {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut seen = |_: u64, _: Option<u64>| {};
        fetch(&client, &spec(port), &path, &stall, &mut seen).await
    });
    // Half the file is on disk once it has gone silent.
    test_support::bound::until("half the file to be on disk", || {
        part(dir.path(), port) == Some(LEN / 2)
    })
    .await;
    notify.notify_one();
    let outcome = test_support::bound::within("the fetch to stall", silent)
        .await
        .unwrap();
    assert!(matches!(outcome, Err(FetchError::Stalled)), "{outcome:?}");
    assert!(!installed(dir.path()));

    *server.mode.lock().unwrap() = Mode::Whole;
    get(&server, dir.path(), &never()).await.unwrap();
    assert!(installed(dir.path()));
}

#[tokio::test]
async fn a_server_that_never_answers_fails_as_stalled() {
    let server = server(Mode::NeverAnswers).await;
    let dir = tempfile::tempdir().unwrap();
    let notify = Arc::new(Notify::new());
    let stall = stall_on(&notify);
    let path = dir.path().to_path_buf();
    let port = server.port;
    let waiting = tokio::spawn(async move {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut seen = |_: u64, _: Option<u64>| {};
        fetch(&client, &spec(port), &path, &stall, &mut seen).await
    });
    // The server has the request and sends nothing back.
    test_support::bound::until("the server to have the request", || {
        !server.ranges.lock().unwrap().is_empty()
    })
    .await;
    notify.notify_one();
    let outcome = test_support::bound::within("the fetch to stall", waiting)
        .await
        .unwrap();
    assert!(matches!(outcome, Err(FetchError::Stalled)), "{outcome:?}");
    assert!(!installed(dir.path()));
}

#[tokio::test]
async fn a_server_that_ignores_the_range_gets_a_clean_restart() {
    let server = server(Mode::IgnoreRange).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(part_path(dir.path(), &spec(server.port)), &body()[..1000]).unwrap();
    get(&server, dir.path(), &never()).await.unwrap();
    assert!(installed(dir.path()));
    assert_eq!(server.ranges.lock().unwrap().clone(), [Some("1000".into())]);
}

#[tokio::test]
async fn a_corrupt_leftover_is_thrown_away_and_the_file_fetched_again_from_its_start() {
    let server = server(Mode::Whole).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(part_path(dir.path(), &spec(server.port)), vec![9u8; 1000]).unwrap();
    get(&server, dir.path(), &never()).await.unwrap();
    assert!(installed(dir.path()));
    assert_eq!(part(dir.path(), server.port), None);
    // The leftover was continued, failed its checksum, and went; the same
    // call then asked for the whole file.
    assert_eq!(
        server.ranges.lock().unwrap().clone(),
        [Some("1000".into()), None]
    );
}

#[tokio::test]
async fn a_whole_leftover_that_is_not_the_model_is_fetched_again_from_its_start() {
    let server = server(Mode::Whole).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(part_path(dir.path(), &spec(server.port)), vec![9u8; LEN]).unwrap();
    get(&server, dir.path(), &never()).await.unwrap();
    assert!(installed(dir.path()));
    assert_eq!(server.ranges.lock().unwrap().clone(), [None]);
}

#[tokio::test]
async fn a_leftover_thrown_away_is_told_as_nothing_received_before_the_second_try() {
    let server = server(Mode::NeverAnswers).await;
    let dir = tempfile::tempdir().unwrap();
    let port = server.port;
    std::fs::write(part_path(dir.path(), &spec(port)), vec![9u8; LEN]).unwrap();
    let notify = Arc::new(Notify::new());
    let stall = stall_on(&notify);
    let path = dir.path().to_path_buf();
    let told = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&told);
    let waiting = tokio::spawn(async move {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut seen = |bytes: u64, of: Option<u64>| seen.lock().unwrap().push((bytes, of));
        fetch(&client, &spec(port), &path, &stall, &mut seen).await
    });
    // The second try's request is with a server that sends nothing back:
    // the download stands at nothing received by then.
    test_support::bound::until("the server to have the request", || {
        !server.ranges.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(told.lock().unwrap().clone(), [(0, Some(LEN as u64))]);
    assert_eq!(part(dir.path(), port), None);
    notify.notify_one();
    let outcome = test_support::bound::within("the fetch to stall", waiting)
        .await
        .unwrap();
    assert!(matches!(outcome, Err(FetchError::Stalled)), "{outcome:?}");
    assert_eq!(server.ranges.lock().unwrap().clone(), [None]);
}

#[tokio::test]
async fn a_file_that_is_wrong_from_its_start_is_fetched_once_and_never_installed() {
    let server = server(Mode::Wrong).await;
    let dir = tempfile::tempdir().unwrap();
    let bad = get(&server, dir.path(), &never()).await;
    assert!(matches!(bad, Err(FetchError::Checksum)), "{bad:?}");
    assert!(!dir.path().join("model.gguf").exists());
    assert_eq!(part(dir.path(), server.port), None);
    assert_eq!(server.ranges.lock().unwrap().clone(), [None]);
}

#[tokio::test]
async fn a_leftover_whose_second_fetch_is_wrong_too_fails_after_that_one_more_try() {
    let server = server(Mode::Wrong).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(part_path(dir.path(), &spec(server.port)), vec![9u8; 1000]).unwrap();
    let bad = get(&server, dir.path(), &never()).await;
    assert!(matches!(bad, Err(FetchError::Checksum)), "{bad:?}");
    assert!(!dir.path().join("model.gguf").exists());
    assert_eq!(part(dir.path(), server.port), None);
    assert_eq!(
        server.ranges.lock().unwrap().clone(),
        [Some("1000".into()), None]
    );
}

#[tokio::test]
async fn a_leftover_the_server_did_not_continue_brings_no_second_try() {
    // The server sends its whole file whatever is asked, so the leftover
    // is no part of what fails the checksum: asking again would only
    // fetch the same wrong file.
    let server = server(Mode::WrongIgnoreRange).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(part_path(dir.path(), &spec(server.port)), vec![9u8; 1000]).unwrap();
    let bad = get(&server, dir.path(), &never()).await;
    assert!(matches!(bad, Err(FetchError::Checksum)), "{bad:?}");
    assert!(!dir.path().join("model.gguf").exists());
    assert_eq!(part(dir.path(), server.port), None);
    assert_eq!(server.ranges.lock().unwrap().clone(), [Some("1000".into())]);
}

#[tokio::test]
async fn a_whole_part_left_before_its_rename_installs_without_a_request() {
    let server = server(Mode::Whole).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(part_path(dir.path(), &spec(server.port)), body()).unwrap();
    get(&server, dir.path(), &never()).await.unwrap();
    assert!(installed(dir.path()));
    assert!(server.ranges.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_file_announced_longer_than_the_model_is_refused_before_anything_is_written() {
    let server = server(Mode::Longer).await;
    let dir = tempfile::tempdir().unwrap();
    match get(&server, dir.path(), &never()).await {
        Err(FetchError::Offered { offered, expected }) => {
            assert_eq!((offered, expected), ((LEN + EXTRA) as u64, LEN as u64));
        }
        other => panic!("expected a refusal before the transfer, got {other:?}"),
    }
    assert_eq!(part(dir.path(), server.port), None, "something was written");
    assert!(!installed(dir.path()));
}

#[tokio::test]
async fn a_file_that_runs_past_the_model_is_cut_off_and_its_part_removed() {
    let server = server(Mode::LongerUnannounced).await;
    let dir = tempfile::tempdir().unwrap();
    match get(&server, dir.path(), &never()).await {
        Err(FetchError::Size { received, expected }) => {
            assert!(received > expected, "{received} {expected}");
            assert_eq!(expected, LEN as u64);
        }
        other => panic!("expected the transfer to be cut off, got {other:?}"),
    }
    assert_eq!(part(dir.path(), server.port), None, "the part was kept");
    assert!(!installed(dir.path()));

    // The next try starts from nothing, not from a wrong file's part.
    *server.mode.lock().unwrap() = Mode::Whole;
    get(&server, dir.path(), &never()).await.unwrap();
    assert!(installed(dir.path()));
    assert_eq!(server.ranges.lock().unwrap().last().unwrap(), &None);
}
