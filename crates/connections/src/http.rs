// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A remote tool server over HTTP: each message is a POST, answered with
//! JSON or with an event stream that carries the response. The session id
//! the server gives on `initialize` (its session header) goes on every later
//! request, and so does a bearer token when the connection has one. A
//! refused token is refreshed once; a refusal without one asks for a
//! sign-in, carrying the metadata address the server named.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE,
};
use reqwest::StatusCode;
use serde_json::Value;

use crate::rpc::{id_of, is_response, BoxFuture, Failure, Transport};

const SESSION: &str = "mcp-session-id";
const VERSION: &str = "mcp-protocol-version";
/// The largest answer the engine reads from a server.
pub(crate) const MAX_BODY: usize = 8 << 20;

/// Where a remote connection's bearer token comes from.
pub trait Bearer: Send + Sync {
    /// The token to send now, if any.
    fn token(&self) -> Option<String>;
    /// Try to get a fresh token after a refusal; true if there is one.
    fn refresh(&self) -> BoxFuture<'_, bool>;
    /// Before a request: get a fresh token if this one is about to end.
    fn ahead(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    /// The header the token goes in as given. None: `Authorization`, as
    /// `Bearer <token>`.
    fn header(&self) -> Option<&HeaderName> {
        None
    }
    /// Whether the person pasted this token, rather than signing in.
    fn pasted(&self) -> bool {
        false
    }
}

/// A token the person pasted: it never refreshes.
pub struct Pasted(pub String);

impl Bearer for Pasted {
    fn token(&self) -> Option<String> {
        Some(self.0.clone())
    }
    fn refresh(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { false })
    }
    fn pasted(&self) -> bool {
        true
    }
}

/// Whether a challenge says the token itself was refused.
fn invalid_token(headers: &HeaderMap) -> bool {
    let challenge = headers.get(WWW_AUTHENTICATE).and_then(|v| v.to_str().ok());
    challenge.is_some_and(|c| c.contains("invalid_token"))
}

/// A pasted token sent as given in a header of its own, as a catalogue
/// entry says. It never refreshes.
pub struct InHeader {
    pub header: HeaderName,
    pub token: String,
}

impl Bearer for InHeader {
    fn token(&self) -> Option<String> {
        Some(self.token.clone())
    }
    fn refresh(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { false })
    }
    fn header(&self) -> Option<&HeaderName> {
        Some(&self.header)
    }
    fn pasted(&self) -> bool {
        true
    }
}

pub struct Http {
    client: reqwest::Client,
    url: String,
    bearer: Option<Arc<dyn Bearer>>,
    session: Mutex<Option<String>>,
    version: Mutex<Option<String>>,
}

/// The HTTP client every remote connection uses: no redirects followed
/// (a token must not follow one to another host), bounded waits.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120))
        .build()
        .expect("the HTTP client builds")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The `resource_metadata` address in a `WWW-Authenticate` challenge.
pub fn resource_metadata(headers: &HeaderMap) -> Option<String> {
    let challenge = headers.get(WWW_AUTHENTICATE)?.to_str().ok()?;
    let at = challenge.find("resource_metadata=")? + "resource_metadata=".len();
    let rest = &challenge[at..];
    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => rest.split([',', ' ']).next()?,
    };
    Some(value.to_string()).filter(|v| !v.is_empty())
}

/// `request` with the connection's token, if it has one, in its header.
pub(crate) fn with_token(
    request: reqwest::RequestBuilder,
    bearer: Option<&Arc<dyn Bearer>>,
) -> Result<reqwest::RequestBuilder, Failure> {
    let Some(token) = bearer.and_then(|b| b.token()) else {
        return Ok(request);
    };
    let (name, value) = match bearer.and_then(|b| b.header()) {
        Some(name) => (name.clone(), token),
        None => (AUTHORIZATION, format!("Bearer {token}")),
    };
    let mut value = HeaderValue::from_str(&value)
        .map_err(|_| Failure::failed("The connection's token is not valid."))?;
    value.set_sensitive(true);
    Ok(request.header(name, value))
}

/// How a refused answer is taken.
pub(crate) enum Refusal {
    /// As it is.
    Final(Failure),
    /// After one refresh of the token, if that gives a fresh one; this
    /// failure if not.
    RefreshFirst(Failure),
}

/// Whether `response` refuses the token, and what that means. A pasted
/// token cannot be refreshed or signed in again. A 403 refuses the token
/// only when it says so: otherwise the token is fine and may not do this
/// one thing.
pub(crate) fn refusal(
    response: &reqwest::Response,
    bearer: Option<&dyn Bearer>,
) -> Option<Refusal> {
    let pasted = bearer.is_some_and(|b| b.pasted());
    let headers = response.headers();
    Some(match response.status() {
        StatusCode::UNAUTHORIZED if pasted => Refusal::Final(Failure::TokenRefused),
        StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN if pasted && invalid_token(headers) => {
            Refusal::Final(Failure::TokenRefused)
        }
        StatusCode::FORBIDDEN if pasted => {
            Refusal::Final(Failure::failed("The tool server answered 403."))
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Refusal::RefreshFirst(Failure::SignIn(resource_metadata(headers)))
        }
        _ => return None,
    })
}

pub(crate) fn unreachable(url: &str, e: reqwest::Error) -> Failure {
    let host = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| url.to_string());
    let why = if e.is_timeout() {
        "it did not answer in time".to_string()
    } else {
        "it could not be reached".to_string()
    };
    Failure::failed(format!("The tool server at {host} is unavailable: {why}."))
}

impl Http {
    pub fn new(client: reqwest::Client, url: String, bearer: Option<Arc<dyn Bearer>>) -> Self {
        Self {
            client,
            url,
            bearer,
            session: Mutex::new(None),
            version: Mutex::new(None),
        }
    }

    async fn post(&self, message: &Value) -> Result<reqwest::Response, Failure> {
        if let Some(bearer) = &self.bearer {
            bearer.ahead().await;
        }
        let mut refreshed = false;
        loop {
            let mut request = self
                .client
                .post(&self.url)
                .header(ACCEPT, "application/json, text/event-stream")
                .header(CONTENT_TYPE, "application/json")
                .json(message);
            if let Some(session) = lock(&self.session).clone() {
                request = request.header(SESSION, session);
            }
            if let Some(version) = lock(&self.version).clone() {
                request = request.header(VERSION, version);
            }
            request = with_token(request, self.bearer.as_ref())?;
            let response = request
                .send()
                .await
                .map_err(|e| unreachable(&self.url, e))?;
            match refusal(&response, self.bearer.as_deref()) {
                Some(Refusal::Final(failure)) => return Err(failure),
                Some(Refusal::RefreshFirst(failure)) => {
                    if !refreshed {
                        if let Some(bearer) = &self.bearer {
                            refreshed = true;
                            if bearer.refresh().await {
                                continue;
                            }
                        }
                    }
                    return Err(failure);
                }
                None => {}
            }
            match response.status() {
                StatusCode::NOT_FOUND if lock(&self.session).is_some() => {
                    // The server forgot the session: start over next time.
                    *lock(&self.session) = None;
                    return Err(Failure::failed("The tool server ended the session."));
                }
                status if !status.is_success() => {
                    return Err(Failure::failed(format!(
                        "The tool server answered {}.",
                        status.as_u16()
                    )));
                }
                _ => {}
            }
            if let Some(session) = response
                .headers()
                .get(SESSION)
                .and_then(|v| v.to_str().ok())
            {
                *lock(&self.session) = Some(session.to_string());
            }
            return Ok(response);
        }
    }
}

/// Why a body was not read.
pub(crate) enum Capped {
    TooLarge,
    Broken,
}

/// A response's whole body, refused as soon as it passes `max` bytes: a
/// server's answer is never buffered past the cap.
pub(crate) async fn read_capped(
    response: reqwest::Response,
    max: usize,
) -> Result<Vec<u8>, Capped> {
    if response.content_length().is_some_and(|n| n > max as u64) {
        return Err(Capped::TooLarge);
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| Capped::Broken)?;
        if body.len() + chunk.len() > max {
            return Err(Capped::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Find the response to `id` in an event stream's `data` lines.
async fn from_events(response: reqwest::Response, id: &str) -> Result<Value, Failure> {
    let mut body = response.bytes_stream();
    let (mut buffer, mut data, mut read) = (Vec::<u8>::new(), String::new(), 0usize);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| Failure::failed("The tool server's answer broke off."))?;
        read += chunk.len();
        if read > MAX_BODY {
            return Err(Failure::failed("The tool server's answer is too large."));
        }
        buffer.extend_from_slice(&chunk);
        while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(rest) = line.strip_prefix("data:") {
                data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
                data.push('\n');
            } else if line.is_empty() && !data.is_empty() {
                let event = std::mem::take(&mut data);
                if let Ok(message) = serde_json::from_str::<Value>(&event) {
                    if is_response(&message) && id_of(&message).as_deref() == Some(id) {
                        return Ok(message);
                    }
                }
            }
        }
    }
    Err(Failure::failed("The tool server ended without answering."))
}

/// Find the response to `id` in a JSON body: one message, or a batch.
fn from_json(body: &[u8], id: &str) -> Result<Value, Failure> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| Failure::failed("The tool server's answer is not JSON."))?;
    let messages = match value {
        Value::Array(items) => items,
        one => vec![one],
    };
    messages
        .into_iter()
        .find(|m| is_response(m) && id_of(m).as_deref() == Some(id))
        .ok_or_else(|| Failure::failed("The tool server answered something else."))
}

impl Transport for Http {
    fn request(&self, message: Value) -> BoxFuture<'_, Result<Value, Failure>> {
        Box::pin(async move {
            let id = id_of(&message).ok_or_else(|| Failure::failed("a request without an id"))?;
            let response = self.post(&message).await?;
            let events = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|t| t.starts_with("text/event-stream"));
            if events {
                return from_events(response, &id).await;
            }
            let body = match read_capped(response, MAX_BODY).await {
                Ok(body) => body,
                Err(Capped::TooLarge) => {
                    return Err(Failure::failed("The tool server's answer is too large."))
                }
                Err(Capped::Broken) => {
                    return Err(Failure::failed("The tool server's answer broke off."))
                }
            };
            from_json(&body, &id)
        })
    }

    fn notify(&self, message: Value) -> BoxFuture<'_, Result<(), Failure>> {
        Box::pin(async move { self.post(&message).await.map(|_| ()) })
    }

    fn agreed(&self, version: &str) {
        *lock(&self.version) = Some(version.to_string());
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let Some(session) = lock(&self.session).take() else {
                return;
            };
            let mut request = self.client.delete(&self.url).header(SESSION, session);
            if let Some(token) = self.bearer.as_ref().and_then(|b| b.token()) {
                request = request.bearer_auth(token);
            }
            let _ = request.send().await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_names_the_metadata_quoted_or_not() {
        let mut headers = HeaderMap::new();
        let quoted = r#"Bearer realm="x", resource_metadata="https://a.example/.well-known/oauth-protected-resource""#;
        headers.insert(WWW_AUTHENTICATE, HeaderValue::from_static(quoted));
        assert_eq!(
            resource_metadata(&headers).as_deref(),
            Some("https://a.example/.well-known/oauth-protected-resource")
        );
        headers.insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer resource_metadata=https://b.example/m, scope=x"),
        );
        assert_eq!(
            resource_metadata(&headers).as_deref(),
            Some("https://b.example/m")
        );
        headers.insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        assert_eq!(resource_metadata(&headers), None);
    }

    /// A loopback server that answers once with `head`, then streams
    /// `body_bytes` of filler, and how much of it was sent.
    async fn serve_once(head: String, body_bytes: usize) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request).await;
            if stream.write_all(head.as_bytes()).await.is_err() {
                return;
            }
            let chunk = vec![b' '; 64 << 10];
            let mut sent = 0;
            while sent < body_bytes {
                if stream.write_all(&chunk).await.is_err() {
                    return; // the reader gave up: what the test wants
                }
                sent += chunk.len();
            }
        });
        url
    }

    #[tokio::test]
    async fn an_answer_past_the_cap_is_refused_before_it_is_buffered() {
        // Said up front.
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", 64 << 20);
        let url = serve_once(head, 0).await;
        let response = reqwest::get(&url).await.unwrap();
        assert!(matches!(
            read_capped(response, 1 << 20).await,
            Err(Capped::TooLarge)
        ));

        // Not said: chunked, and far past the cap.
        let head = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_string();
        let url = serve_once(head, 4 << 20).await;
        let response = reqwest::get(&url).await.unwrap();
        assert!(matches!(
            read_capped(response, 1 << 20).await,
            Err(Capped::TooLarge)
        ));

        // Under the cap, read whole.
        let head = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_string();
        let url = serve_once(head, 0).await;
        let response = reqwest::get(&url).await.unwrap();
        assert_eq!(read_capped(response, 1 << 20).await.ok().unwrap(), b"{}");
    }

    #[test]
    fn a_batch_answers_by_id() {
        let body = br#"[{"jsonrpc":"2.0","method":"notifications/x"},{"jsonrpc":"2.0","id":3,"result":{"ok":true}}]"#;
        assert_eq!(from_json(body, "3").unwrap()["result"]["ok"], true);
        assert!(from_json(body, "4").is_err());
    }
}
