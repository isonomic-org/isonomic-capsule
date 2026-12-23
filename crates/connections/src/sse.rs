// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A remote tool server over the older event-stream transport, for
//! catalogue entries marked `sse` only. The engine opens a GET stream; its
//! first `endpoint` event names where to POST each message, and every
//! answer comes back as a `message` event on the stream, matched to its
//! request by id. The rules are the HTTP transport's: no redirect is
//! followed, an answer past 8 MB is refused, a token goes on the stream and
//! on every POST, and a refused one is refreshed once or asks for a
//! sign-in. The endpoint must be on the stream's own origin (scheme, host
//! and port), so a token never goes anywhere else. A stream that breaks off
//! fails every request still waiting, and every later one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::Url;
use serde_json::Value;
use tokio::sync::oneshot;

use crate::http::{answered, refusal, unreachable, with_token, Bearer, Refusal, MAX_BODY};
use crate::inbox::{route, Inbox};
use crate::rpc::{id_of, is_response, BoxFuture, Failure, Transport};

/// How long the stream may take to name its endpoint.
const ENDPOINT_WAIT: Duration = Duration::from_secs(30);
/// How long a request waits for its answer on the stream.
const ANSWER_WAIT: Duration = Duration::from_secs(120);
/// How long one stream may stay open; the client's own bound is for one
/// answer, and a stream carries every answer of a session.
const STREAM_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

const ENDED: &str = "The tool server's stream ended.";
const BROKE: &str = "The tool server's stream broke off.";
const TOO_LARGE: &str = "The tool server's answer is too large.";

/// One event of a stream: its name (`message` when it gives none) and
/// its data lines, joined.
pub(crate) struct Event {
    pub name: String,
    pub data: String,
}

/// The events of a response body, each refused past [`MAX_BODY`].
pub(crate) struct Events<S> {
    body: S,
    buffer: Vec<u8>,
    /// How much of `buffer` is known to hold no line end.
    scanned: usize,
    name: String,
    data: String,
}

impl<S, B, E> Events<S>
where
    S: Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
{
    pub fn new(body: S) -> Self {
        Self {
            body,
            buffer: Vec::new(),
            scanned: 0,
            name: String::new(),
            data: String::new(),
        }
    }

    /// The next event; None when the stream ends.
    pub async fn next(&mut self) -> Result<Option<Event>, Failure> {
        loop {
            while let Some(at) = self.buffer[self.scanned..].iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=self.scanned + at).collect();
                self.scanned = 0;
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end_matches(['\r', '\n']);
                if line.is_empty() {
                    let name = std::mem::take(&mut self.name);
                    if self.data.is_empty() {
                        continue;
                    }
                    let mut data = std::mem::take(&mut self.data);
                    data.pop();
                    let name = if name.is_empty() {
                        "message".into()
                    } else {
                        name
                    };
                    return Ok(Some(Event { name, data }));
                }
                let (field, value) = line.split_once(':').unwrap_or((line, ""));
                let value = value.strip_prefix(' ').unwrap_or(value);
                match field {
                    "event" => self.name = value.to_string(),
                    "data" => {
                        self.data.push_str(value);
                        self.data.push('\n');
                    }
                    _ => {} // a comment, an id or a retry: nothing to the engine
                }
            }
            self.scanned = self.buffer.len();
            if self.buffer.len() + self.data.len() > MAX_BODY {
                return Err(Failure::failed(TOO_LARGE));
            }
            match self.body.next().await {
                Some(Ok(chunk)) => self.buffer.extend_from_slice(chunk.as_ref()),
                Some(Err(_)) => return Err(Failure::away(BROKE)),
                None => return Ok(None),
            }
        }
    }
}

/// What the stream and the requests share.
struct Shared {
    client: reqwest::Client,
    url: String,
    endpoint: Url,
    bearer: Option<Arc<dyn Bearer>>,
    waiting: Mutex<Waiting>,
    /// Where the server's own messages go ([`Transport::attach`]).
    inbox: Mutex<Option<Inbox>>,
}

#[derive(Default)]
struct Waiting {
    answers: HashMap<String, oneshot::Sender<Result<Value, Failure>>>,
    /// Why the stream ended, once it has.
    ended: Option<Failure>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Send what `build` makes, with the token, refreshing it once after a
/// refusal.
async fn send(
    url: &str,
    bearer: Option<&Arc<dyn Bearer>>,
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, Failure> {
    if let Some(bearer) = bearer {
        bearer.ahead().await;
    }
    let mut refreshed = false;
    loop {
        let request = with_token(build(), bearer)?;
        let response = request.send().await.map_err(|e| unreachable(url, e))?;
        match refusal(&response, bearer.map(|b| &**b)) {
            Some(Refusal::Final(failure)) => return Err(failure),
            Some(Refusal::RefreshFirst(failure)) => {
                if let (false, Some(bearer)) = (refreshed, bearer) {
                    refreshed = true;
                    if bearer.refresh().await {
                        continue;
                    }
                }
                return Err(failure);
            }
            None => {}
        }
        let status = response.status();
        if !status.is_success() {
            return Err(answered(status));
        }
        return Ok(response);
    }
}

/// Where the stream says to send messages: `named`, read against the
/// stream's address, on the stream's own origin and with no credentials.
pub(crate) fn endpoint(stream: &Url, named: &str) -> Result<Url, Failure> {
    let refused = || {
        Failure::failed(
            "The tool server named a place to send messages on another host, so nothing was \
             sent there.",
        )
    };
    let endpoint = stream.join(named.trim()).map_err(|_| refused())?;
    let plain = endpoint.username().is_empty() && endpoint.password().is_none();
    if endpoint.origin() != stream.origin() || !plain {
        return Err(refused());
    }
    Ok(endpoint)
}

impl Shared {
    async fn post(&self, message: &Value) -> Result<(), Failure> {
        let build = || {
            self.client
                .post(self.endpoint.clone())
                .header(CONTENT_TYPE, "application/json")
                .json(message)
        };
        send(&self.url, self.bearer.as_ref(), build).await.map(drop)
    }

    /// One `message` event: an answer goes to its request; a request from
    /// the server is answered.
    fn take(self: &Arc<Self>, data: &str) {
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return;
        };
        let messages = match value {
            Value::Array(items) => items,
            one => vec![one],
        };
        for message in messages {
            if is_response(&message) {
                let Some(id) = id_of(&message) else { continue };
                if let Some(answer) = lock(&self.waiting).answers.remove(&id) {
                    let _ = answer.send(Ok(message));
                }
            } else if let Some(answer) = route(lock(&self.inbox).as_ref(), &message) {
                let shared = Arc::clone(self);
                tokio::spawn(async move {
                    let answer = answer.await;
                    let _ = shared.post(&answer).await;
                });
            }
        }
    }

    /// The stream ended: every request waiting, and every later one, fails.
    fn end(&self, why: Failure) {
        let mut waiting = lock(&self.waiting);
        for (_, answer) in waiting.answers.drain() {
            let _ = answer.send(Err(why.clone()));
        }
        waiting.ended.get_or_insert(why);
    }
}

async fn read<S, B, E>(shared: Arc<Shared>, mut events: Events<S>)
where
    S: Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
{
    let why = loop {
        match events.next().await {
            Ok(Some(event)) if event.name == "message" => shared.take(&event.data),
            Ok(Some(_)) => {}
            Ok(None) => break Failure::away(ENDED),
            Err(failure) => break failure,
        }
    };
    shared.end(why.clone());
    if let (Failure::Failed(why) | Failure::Away(why), Some(inbox)) =
        (why, lock(&shared.inbox).as_ref())
    {
        inbox.ended(&why);
    }
}

/// A request's place among those waiting, given up when it is done.
struct Ticket<'a>(&'a Shared, String);

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        lock(&self.0.waiting).answers.remove(&self.1);
    }
}

pub struct Sse {
    shared: Arc<Shared>,
    reader: tokio::task::JoinHandle<()>,
}

impl Sse {
    /// Open the stream at `url` and wait for its endpoint.
    pub async fn connect(
        client: reqwest::Client,
        url: String,
        bearer: Option<Arc<dyn Bearer>>,
    ) -> Result<Self, Failure> {
        let stream_url = Url::parse(&url)
            .map_err(|_| Failure::failed("The tool server's address is not valid."))?;
        let build = || {
            client
                .get(stream_url.clone())
                .header(ACCEPT, "text/event-stream")
                .timeout(STREAM_LIFETIME)
        };
        let response = send(&url, bearer.as_ref(), build).await?;
        let events = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("text/event-stream"));
        if !events {
            return Err(Failure::failed(
                "The tool server did not answer with an event stream.",
            ));
        }
        let mut events = Events::new(Box::pin(response.bytes_stream()));
        let named = async {
            loop {
                match events.next().await? {
                    Some(event) if event.name == "endpoint" => return Ok(event.data),
                    Some(_) => {}
                    None => {
                        return Err(Failure::away(
                            "The tool server's stream ended before it said where to send \
                             messages.",
                        ))
                    }
                }
            }
        };
        let named = tokio::time::timeout(ENDPOINT_WAIT, named)
            .await
            .map_err(|_| Failure::away("The tool server's stream did not start in time."))??;
        let shared = Arc::new(Shared {
            endpoint: endpoint(&stream_url, &named)?,
            client,
            url,
            bearer,
            waiting: Mutex::default(),
            inbox: Mutex::default(),
        });
        let reader = tokio::spawn(read(Arc::clone(&shared), events));
        Ok(Self { shared, reader })
    }
}

impl Drop for Sse {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Transport for Sse {
    fn request(&self, message: Value) -> BoxFuture<'_, Result<Value, Failure>> {
        Box::pin(async move {
            let id = id_of(&message).ok_or_else(|| Failure::failed("a request without an id"))?;
            let (tx, rx) = oneshot::channel();
            {
                let mut waiting = lock(&self.shared.waiting);
                if let Some(why) = &waiting.ended {
                    return Err(why.clone());
                }
                waiting.answers.insert(id.clone(), tx);
            }
            let _ticket = Ticket(&self.shared, id);
            self.shared.post(&message).await?;
            match tokio::time::timeout(ANSWER_WAIT, rx).await {
                Ok(Ok(answer)) => answer,
                Ok(Err(_)) => Err(Failure::away(BROKE)),
                Err(_) => Err(Failure::away("The tool server did not answer in time.")),
            }
        })
    }

    fn notify(&self, message: Value) -> BoxFuture<'_, Result<(), Failure>> {
        Box::pin(async move {
            if let Some(why) = &lock(&self.shared.waiting).ended {
                return Err(why.clone());
            }
            self.shared.post(&message).await
        })
    }

    fn attach(&self, inbox: Inbox) {
        *lock(&self.shared.inbox) = Some(inbox);
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.reader.abort();
            self.shared.end(Failure::away(ENDED));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(chunks: &[&str]) -> Events<impl Stream<Item = Result<Vec<u8>, ()>> + Unpin> {
        let chunks: Vec<Result<Vec<u8>, ()>> =
            chunks.iter().map(|c| Ok(c.as_bytes().to_vec())).collect();
        Events::new(futures_util::stream::iter(chunks))
    }

    #[tokio::test]
    async fn events_are_read_across_chunks_with_their_names() {
        let mut e = events(&[
            ": a comment\r\nevent: endpoint\r\ndata: /messages?s=1\r\n\r\n",
            "data: {\"a\":\ndata: 1}\n",
            "\nid: 7\nretry: 10\n\n",
        ]);
        let first = e.next().await.unwrap().unwrap();
        assert_eq!(
            (first.name.as_str(), first.data.as_str()),
            ("endpoint", "/messages?s=1")
        );
        let second = e.next().await.unwrap().unwrap();
        assert_eq!(
            (second.name.as_str(), second.data.as_str()),
            ("message", "{\"a\":\n1}")
        );
        assert!(e.next().await.unwrap().is_none(), "no data, no event");
    }

    #[tokio::test]
    async fn an_event_past_the_cap_is_refused() {
        let big = format!("data: {}", "x".repeat(MAX_BODY + 1));
        let mut e = events(&[&big]);
        assert_eq!(e.next().await.err(), Some(Failure::failed(TOO_LARGE)));
    }

    #[test]
    fn the_endpoint_stays_on_the_streams_origin() {
        let stream = Url::parse("https://tools.example/sse").unwrap();
        let at = |named: &str| endpoint(&stream, named).map(String::from);
        assert_eq!(
            at("/messages?s=1").unwrap(),
            "https://tools.example/messages?s=1"
        );
        assert_eq!(at("messages").unwrap(), "https://tools.example/messages");
        assert_eq!(
            at("https://tools.example:443/m").unwrap(),
            "https://tools.example/m"
        );
        for other in [
            "https://evil.example/messages",
            "//evil.example/messages",
            "http://tools.example/messages",
            "https://tools.example:8443/messages",
            "https://me@tools.example/messages",
        ] {
            assert!(at(other).is_err(), "{other}");
        }
    }
}
