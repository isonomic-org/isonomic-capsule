// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The page the person's browser comes back to after a sign-in: a listener
//! on 127.0.0.1 at a port the system picks (or the one the engine is
//! configured with, or one handed to it already bound), owned by the
//! engine for one sign-in at a time. It takes one return to `/callback`
//! whose `state` matches, answers with a short page, and hands back the
//! code. A caller that checks the code before the person is told they are
//! signed in takes the return itself ([`Loopback::returned`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// How long a sign-in may take in the browser.
pub const SIGN_IN_WAIT: Duration = Duration::from_secs(600);

/// What a return says when the person turned the sign-in down.
pub const TURNED_DOWN: &str = "The sign-in was turned down.";

/// What a sign-in says once [`SIGN_IN_WAIT`] has passed.
pub const TOO_LONG: &str = "The sign-in took longer than ten minutes.";

/// How long one connection to the page may take to send its request.
const READ_WAIT: Duration = Duration::from_secs(5);

/// How many connections to the page are read at once. Past this, a new
/// one is closed at once: a local process opening sockets without end
/// cannot hold the engine's descriptors.
const MAX_READING: usize = 16;

pub struct Loopback {
    listener: TcpListener,
    port: u16,
    /// Held while a sign-in uses a listener handed to the engine.
    _busy: Option<Busy>,
}

/// A listener on 127.0.0.1 for the fixed-port sign-in page, bound before
/// it is handed to the engine. One sign-in uses it at a time.
#[derive(Clone)]
pub struct SignInListener {
    listener: Arc<std::net::TcpListener>,
    busy: Arc<AtomicBool>,
}

impl SignInListener {
    pub fn new(listener: std::net::TcpListener) -> Self {
        Self {
            listener: Arc::new(listener),
            busy: Arc::default(),
        }
    }

    /// The port it listens at.
    pub fn port(&self) -> Option<u16> {
        self.listener.local_addr().ok().map(|a| a.port())
    }
}

impl std::fmt::Debug for SignInListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignInListener")
            .field("port", &self.port())
            .finish()
    }
}

/// Frees a handed listener for the next sign-in when dropped.
struct Busy(Arc<AtomicBool>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

const DONE: &str = "<!doctype html><meta charset=utf-8><title>Signed in</title>\
    <body style=\"font-family:system-ui,sans-serif;padding:48px\">\
    <h2>You're signed in.</h2><p>You can close this window and go back to Isonomic.</p>";
const REFUSED: &str = "<!doctype html><meta charset=utf-8><title>Not signed in</title>\
    <body style=\"font-family:system-ui,sans-serif;padding:48px\">\
    <h2>The sign-in did not finish.</h2><p>Go back to Isonomic and try again.</p>";

/// A sign-in's matching return: its code, and the browser still waiting
/// for the page that says how it went. Dropped unanswered, the browser
/// sees the connection close.
pub struct Return {
    pub code: String,
    stream: tokio::net::TcpStream,
}

impl Return {
    /// Tell the browser whether the person is signed in.
    pub async fn answer(mut self, signed_in: bool) {
        respond(&mut self.stream, if signed_in { DONE } else { REFUSED }).await;
    }
}

impl Loopback {
    /// Listen at `port`; 0 lets the system pick one.
    pub async fn bind(port: u16) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| format!("The sign-in page could not start: {e}."))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("The sign-in page could not start: {e}."))?
            .port();
        Ok(Self {
            listener,
            port,
            _busy: None,
        })
    }

    /// Listen on `handed`, a listener bound for the engine, if no other
    /// sign-in is using it.
    pub fn on(handed: &SignInListener) -> Result<Self, String> {
        let fail = |e: std::io::Error| format!("The sign-in page could not start: {e}.");
        if handed.busy.swap(true, Ordering::SeqCst) {
            return Err("Another sign-in is using the sign-in page; finish it first.".into());
        }
        let busy = Busy(Arc::clone(&handed.busy));
        let own = handed.listener.try_clone().map_err(fail)?;
        own.set_nonblocking(true).map_err(fail)?;
        let port = own.local_addr().map_err(fail)?.port();
        let listener = TcpListener::from_std(own).map_err(fail)?;
        Ok(Self {
            listener,
            port,
            _busy: Some(busy),
        })
    }

    /// Where the sign-in server sends the browser back.
    pub fn redirect(&self) -> String {
        format!("http://127.0.0.1:{}/callback", self.port)
    }

    /// Wait for the browser's return with `state`, tell it the person is
    /// signed in, and give its code.
    pub async fn code(self, state: &str) -> Result<String, String> {
        let returned = self.returned(state).await?;
        let code = returned.code.clone();
        returned.answer(true).await;
        Ok(code)
    }

    /// Wait for the browser's return with `state`, and give it unanswered.
    /// A return that says the sign-in failed is answered here.
    pub async fn returned(self, state: &str) -> Result<Return, String> {
        let wait = async {
            // Each connection's request is read on its own, so a client
            // that connects and says nothing holds only itself, never the
            // page, and is dropped after `READ_WAIT`.
            let mut reading = tokio::task::JoinSet::new();
            loop {
                let (mut stream, buf, n) = tokio::select! {
                    accepted = self.listener.accept() => {
                        let (mut stream, _) = accepted.map_err(|e| e.to_string())?;
                        if reading.len() >= MAX_READING {
                            continue;
                        }
                        reading.spawn(async move {
                            let mut buf = vec![0u8; 8192];
                            match tokio::time::timeout(READ_WAIT, stream.read(&mut buf)).await {
                                Ok(Ok(n)) => Some((stream, buf, n)),
                                _ => None,
                            }
                        });
                        continue;
                    }
                    Some(read) = reading.join_next() => match read {
                        Ok(Some(read)) => read,
                        _ => continue,
                    },
                };
                let head = String::from_utf8_lossy(&buf[..n]);
                let target = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_string();
                if !target.starts_with("/callback") {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    continue;
                }
                let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
                    respond(&mut stream, REFUSED).await;
                    continue;
                };
                let get = |k: &str| {
                    url.query_pairs()
                        .find(|(name, _)| name == k)
                        .map(|(_, v)| v.into_owned())
                };
                let refused = match (get("state"), get("code"), get("error")) {
                    (Some(s), Some(code), None) if s == state => {
                        return Ok(Return { code, stream });
                    }
                    (s, _, _) if s.as_deref() != Some(state) => {
                        // Not this sign-in's return, or no state at all:
                        // anything on this machine can reach the page, so
                        // only the matching return may end the sign-in.
                        respond(&mut stream, REFUSED).await;
                        continue;
                    }
                    (_, _, Some(_)) => TURNED_DOWN,
                    _ => "The sign-in came back without a code.",
                };
                respond(&mut stream, REFUSED).await;
                return Err(refused.to_string());
            }
        };
        tokio::time::timeout(SIGN_IN_WAIT, wait)
            .await
            .map_err(|_| TOO_LONG.to_string())?
    }
}

async fn respond(stream: &mut tokio::net::TcpStream, body: &str) {
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn visit(port: u16, target: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let request = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        // A page that closed the connection unread may refuse the write.
        let _ = stream.write_all(request.as_bytes()).await;
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply).await;
        reply
    }

    /// On the real clock: the page's sockets are real, so a paused clock
    /// could pass the read wait while a request is still on its way. The
    /// silent client is never waited on, so no wait has to pass.
    #[tokio::test]
    async fn only_the_matching_return_ends_the_sign_in() {
        let page = Loopback::bind(0).await.unwrap();
        let port = page.port;
        let waiting = tokio::spawn(page.code("s1"));

        // A client that connects and says nothing is dropped, not waited on.
        let _silent = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        // Returns with no state, another state, or a malformed target are
        // answered and ignored.
        visit(port, "/callback?code=stolen").await;
        visit(port, "/callback?error=access_denied").await;
        visit(port, "/callback?state=other&code=x").await;
        visit(port, "/callback?%zz").await;
        let done = visit(port, "/callback?state=s1&code=good").await;
        assert!(done.contains("signed in"), "{done}");
        assert_eq!(waiting.await.unwrap(), Ok("good".to_string()));
    }

    #[tokio::test]
    async fn silent_clients_past_the_limit_are_closed_and_the_page_stays() {
        let page = Loopback::bind(0).await.unwrap();
        let port = page.port;
        let waiting = tokio::spawn(page.code("s1"));

        let mut silent = Vec::new();
        for _ in 0..MAX_READING {
            silent.push(
                tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap(),
            );
        }
        // Accepted in order, so this one finds every reader busy.
        assert_eq!(visit(port, "/callback?state=s1&code=early").await, "");

        // Once they hang up their readers finish, and the return gets in.
        drop(silent);
        loop {
            let reply = visit(port, "/callback?state=s1&code=good").await;
            if reply.contains("signed in") {
                break;
            }
            assert_eq!(reply, "", "only a closed connection while readers drain");
            tokio::task::yield_now().await;
        }
        assert_eq!(waiting.await.unwrap(), Ok("good".to_string()));
    }
}
