// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A remote tool server over HTTP: each message is a POST, answered with
//! JSON or with an event stream that carries the response. The session id
//! the server gives on `initialize` (its session header) goes on every later
//! request, and so does a bearer token when the connection has one. A
//! refused token is refreshed once; a refusal without one asks for a
//! sign-in, carrying the metadata address the server named. A server that
//! says it may send notices of its own sends them on a listening stream
//! the engine opens once the session is (see [`crate::http_listen`]).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE,
};
use reqwest::StatusCode;
use serde_json::Value;

use tokio::task::JoinHandle;

use crate::http_body::from_json;
pub(crate) use crate::http_body::{read_capped, Capped};
use crate::http_listen;
use crate::inbox::Inbox;
use crate::rpc::{id_of, BoxFuture, Failure, Transport};

const SESSION: &str = "mcp-session-id";
/// How long the listening stream may stay open.
const LISTEN_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
const SESSION_ENDED: &str = "The tool server ended the session.";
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

/// What the requests and the listening stream share.
pub(crate) struct Inner {
    client: reqwest::Client,
    url: String,
    bearer: Option<Arc<dyn Bearer>>,
    session: Mutex<Option<String>>,
    version: Mutex<Option<String>>,
    /// Where the server's own messages go ([`Transport::attach`]).
    pub(crate) inbox: Mutex<Option<Inbox>>,
}

pub struct Http {
    inner: Arc<Inner>,
    /// The stream the server sends its own messages on, once opened.
    listening: Mutex<Option<JoinHandle<()>>>,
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

/// What an answer of `status`, neither a success nor a refused token, is:
/// a server that is busy or down may answer later.
pub(crate) fn answered(status: StatusCode) -> Failure {
    let message = format!("The tool server answered {}.", status.as_u16());
    match status {
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => Failure::Away(message),
        status if status.is_server_error() => Failure::Away(message),
        _ => Failure::Failed(message),
    }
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
    Failure::Away(format!("The tool server at {host} is unavailable: {why}."))
}

impl Http {
    pub fn new(client: reqwest::Client, url: String, bearer: Option<Arc<dyn Bearer>>) -> Self {
        let inner = Inner {
            client,
            url,
            bearer,
            session: Mutex::new(None),
            version: Mutex::new(None),
            inbox: Mutex::new(None),
        };
        Self {
            inner: Arc::new(inner),
            listening: Mutex::new(None),
        }
    }

    fn stop_listening(&self) {
        if let Some(stream) = lock(&self.listening).take() {
            stream.abort();
        }
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        self.stop_listening();
    }
}

impl Inner {
    /// A GET for the listening stream, with the session's headers and
    /// token.
    pub(crate) fn listen_request(&self) -> Result<reqwest::RequestBuilder, Failure> {
        let mut request = self
            .client
            .get(&self.url)
            .header(ACCEPT, "text/event-stream")
            .timeout(LISTEN_LIFETIME);
        if let Some(session) = lock(&self.session).clone() {
            request = request.header(SESSION, session);
        }
        if let Some(version) = lock(&self.version).clone() {
            request = request.header(VERSION, version);
        }
        with_token(request, self.bearer.as_ref())
    }

    pub(crate) async fn post(&self, message: &Value) -> Result<reqwest::Response, Failure> {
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
                    if let Some(inbox) = lock(&self.inbox).as_ref() {
                        inbox.ended(SESSION_ENDED);
                    }
                    return Err(Failure::failed(SESSION_ENDED));
                }
                status if !status.is_success() => {
                    return Err(answered(status));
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

impl Transport for Http {
    fn request(&self, message: Value) -> BoxFuture<'_, Result<Value, Failure>> {
        Box::pin(async move {
            let id = id_of(&message).ok_or_else(|| Failure::failed("a request without an id"))?;
            let response = self.inner.post(&message).await?;
            let events = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|t| t.starts_with("text/event-stream"));
            if events {
                return http_listen::from_events(&self.inner, response, &id).await;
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
        Box::pin(async move { self.inner.post(&message).await.map(|_| ()) })
    }

    fn agreed(&self, version: &str) {
        *lock(&self.inner.version) = Some(version.to_string());
    }

    fn attach(&self, inbox: Inbox) {
        *lock(&self.inner.inbox) = Some(inbox);
    }

    /// A server that may send notices of its own sends them on a stream
    /// the engine opens with a GET; one that offers none is not asked.
    fn opened(&self, listen: bool) {
        if listen {
            let stream = tokio::spawn(http_listen::listen(Arc::clone(&self.inner)));
            if let Some(before) = lock(&self.listening).replace(stream) {
                before.abort();
            }
        }
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.stop_listening();
            let inner = &self.inner;
            let Some(session) = lock(&inner.session).take() else {
                return;
            };
            let request = inner.client.delete(&inner.url).header(SESSION, session);
            // The token in its own header, as on every other request.
            if let Ok(request) = with_token(request, inner.bearer.as_ref()) {
                let _ = request.send().await;
            }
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
}
