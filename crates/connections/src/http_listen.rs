// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a remote server over HTTP sends on its own: the messages before
//! a response in a POST's event stream, and those on the listening stream
//! (a GET the engine opens once the session is, when the server says it
//! may send notices). Each goes to the session's inbox; the answer to a
//! request is POSTed back when it is ready. A server that does not offer
//! the listening stream (405, or no event stream) is not asked again for
//! this session; a stream that ends is not reopened.

use std::sync::Arc;

use futures_util::StreamExt;
use reqwest::header::CONTENT_TYPE;
use serde_json::Value;

use crate::http::{Inner, MAX_BODY};
use crate::inbox::route;
use crate::rpc::{id_of, is_response, Failure};
use crate::sse::Events;

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Hand `message` to the inbox and POST back its answer, if it has one.
fn take(inner: &Arc<Inner>, message: &Value) {
    let Some(answer) = route(lock(&inner.inbox).as_ref(), message) else {
        return;
    };
    let inner = Arc::clone(inner);
    tokio::spawn(async move {
        let answer = answer.await;
        let _ = inner.post(&answer).await;
    });
}

/// Every message in an event's data: one, or a batch.
fn messages(data: &str) -> Vec<Value> {
    match serde_json::from_str::<Value>(data) {
        Ok(Value::Array(items)) => items,
        Ok(one) => vec![one],
        Err(_) => Vec::new(),
    }
}

/// Find the response to `id` in a POST's event stream (its `data` lines,
/// at most [`MAX_BODY`] bytes in all); what else the server sends there
/// goes to the inbox.
pub(crate) async fn from_events(
    inner: &Arc<Inner>,
    response: reqwest::Response,
    id: &str,
) -> Result<Value, Failure> {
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
                for message in messages(&event) {
                    if !is_response(&message) {
                        take(inner, &message);
                    } else if id_of(&message).as_deref() == Some(id) {
                        return Ok(message);
                    }
                }
            }
        }
    }
    Err(Failure::failed("The tool server ended without answering."))
}

/// Read the listening stream until it ends, each event capped by
/// [`Events`]. Responses on it are not waited for by anything and are
/// dropped.
pub(crate) async fn listen(inner: Arc<Inner>) {
    let Ok(request) = inner.listen_request() else {
        return;
    };
    let Ok(response) = request.send().await else {
        return;
    };
    let streams = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/event-stream"));
    if !response.status().is_success() || !streams {
        return;
    }
    let mut events = Events::new(Box::pin(response.bytes_stream()));
    while let Ok(Some(event)) = events.next().await {
        if event.name != "message" {
            continue;
        }
        for message in messages(&event.data) {
            if !is_response(&message) {
                take(&inner, &message);
            }
        }
    }
}
