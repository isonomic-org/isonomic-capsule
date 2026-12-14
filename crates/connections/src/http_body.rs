// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading a server's answer over HTTP: whole and capped, or one message
//! out of a JSON body.

use futures_util::StreamExt;
use serde_json::Value;

use crate::rpc::{id_of, is_response, Failure};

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

/// Find the response to `id` in a JSON body: one message, or a batch.
pub(crate) fn from_json(body: &[u8], id: &str) -> Result<Value, Failure> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
