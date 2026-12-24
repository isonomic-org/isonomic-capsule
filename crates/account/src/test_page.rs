// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The wallet sign-in page of a test build, served by the engine itself on
//! 127.0.0.1 at a port the system picks: three fixed files, and `/message`,
//! which says what the connected wallet is to sign, to a page that knows
//! the sign-in's `state`. Nothing here signs anybody in: the page's answer
//! goes to the sign-in's own loopback page.

use std::net::Ipv4Addr;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use crate::{page, Accounts, Page};

/// How long a request may take to arrive, how long to answer, and how many are served at once.
const WAIT: Duration = Duration::from_secs(5);
const ANSWER: Duration = Duration::from_secs(60);
const MAX_OPEN: usize = 16;

const HTML: &str = "text/html; charset=utf-8";
const JSON: &str = "application/json";
const SCRIPT: &str = "text/javascript; charset=utf-8";

fn file(path: &str) -> Option<(&'static str, &'static str)> {
    match path {
        "/" => Some((HTML, include_str!("../page/index.html"))),
        "/main.mjs" => Some((SCRIPT, include_str!("../page/main.mjs"))),
        "/page.mjs" => Some((SCRIPT, include_str!("../page/page.mjs"))),
        _ => None,
    }
}

/// A port for the page, and the page's address there.
pub(crate) fn bind() -> Result<(TcpListener, Page), String> {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
    let listener = listener.map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let listener = TcpListener::from_std(listener).map_err(|e| e.to_string())?;
    let page = Page::parse(&format!("http://127.0.0.1:{port}/")).ok_or("not an address")?;
    Ok((listener, page))
}

/// Serve the page of `accounts` for as long as the runtime lives.
pub(crate) fn serve(listener: TcpListener, accounts: &Arc<Accounts>) {
    let accounts = Arc::downgrade(accounts);
    tokio::spawn(async move {
        let turns = Arc::new(Semaphore::new(MAX_OPEN));
        while let Ok(turn) = Arc::clone(&turns).acquire_owned().await {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let accounts = Weak::clone(&accounts);
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(ANSWER, answer(stream, &accounts)).await;
                        drop(turn);
                    });
                }
                // Out of descriptors, or the browser went away already.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    });
}

/// The target of a `GET` on `stream`; `None` for anything else.
async fn target(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf).await {
            Ok(n) if n > 0 && head.len() < 16 * 1024 => head.extend_from_slice(&buf[..n]),
            _ => return None,
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut words = head.split_whitespace();
    match (words.next(), words.next()) {
        (Some("GET"), Some(target)) => Some(target.to_string()),
        _ => None,
    }
}

/// `{"message": …}` for the wallet to sign, or `{"why": …}` to show.
async fn message(accounts: &Weak<Accounts>, target: &str) -> Option<String> {
    let url = reqwest::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    let param = |name: &str| {
        let found = url.query_pairs().find(|(k, _)| k == name);
        found.map(|(_, v)| v.into_owned())
    };
    let (state, wallet) = (param("state")?, param("wallet")?);
    let wallet = page::hex(&wallet)?.try_into().ok()?;
    let accounts = accounts.upgrade()?;
    let asked = crate::blocking(move || accounts.message(&state, &wallet)).await?;
    let told = match asked {
        Ok(message) => serde_json::json!({ "message": message }),
        Err(why) => serde_json::json!({ "why": why }),
    };
    Some(told.to_string())
}

async fn answer(mut stream: TcpStream, accounts: &Weak<Accounts>) {
    let Ok(Some(target)) = tokio::time::timeout(WAIT, target(&mut stream)).await else {
        return;
    };
    let found = match target.split('?').next().unwrap_or_default() {
        "/message" => message(accounts, &target).await.map(|body| (JSON, body)),
        path => file(path).map(|(kind, body)| (kind, body.to_string())),
    };
    let (status, (kind, body)) = match found {
        Some(found) => ("200 OK", found),
        None => ("404 Not Found", (HTML, String::new())),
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
