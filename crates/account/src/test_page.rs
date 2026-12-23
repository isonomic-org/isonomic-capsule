// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The wallet sign-in page of a test build, served by the engine itself on
//! 127.0.0.1 at a port the system picks. Three fixed files and nothing
//! else: the page takes no request that changes anything, and its answer
//! goes to the sign-in's own loopback page.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use crate::Page;

/// How long one connection may take, and how many are served at once.
const WAIT: Duration = Duration::from_secs(5);
const MAX_OPEN: usize = 16;

const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";

fn file(path: &str) -> Option<(&'static str, &'static str)> {
    match path {
        "/" => Some((HTML, include_str!("../page/index.html"))),
        "/main.mjs" => Some((SCRIPT, include_str!("../page/main.mjs"))),
        "/page.mjs" => Some((SCRIPT, include_str!("../page/page.mjs"))),
        _ => None,
    }
}

/// Serve the page for as long as the runtime lives; where it is.
pub(crate) fn serve() -> Result<Page, String> {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
    let listener = listener.map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let listener = TcpListener::from_std(listener).map_err(|e| e.to_string())?;
    let page = Page::parse(&format!("http://127.0.0.1:{port}/")).ok_or("not an address")?;
    tokio::spawn(async move {
        let turns = Arc::new(Semaphore::new(MAX_OPEN));
        while let Ok(turn) = Arc::clone(&turns).acquire_owned().await {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(WAIT, answer(stream)).await;
                        drop(turn);
                    });
                }
                // Out of descriptors, or the browser went away already.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    });
    Ok(page)
}

async fn answer(mut stream: TcpStream) {
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf).await {
            Ok(n) if n > 0 && head.len() < 16 * 1024 => head.extend_from_slice(&buf[..n]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut words = head.split_whitespace();
    let found = match (words.next(), words.next()) {
        (Some("GET"), Some(target)) => file(target.split('?').next().unwrap_or_default()),
        _ => None,
    };
    let (status, (kind, body)) = match found {
        Some(found) => ("200 OK", found),
        None => ("404 Not Found", (HTML, "")),
    };
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: frame-ancestors 'none'\r\nReferrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes()).await;
}
