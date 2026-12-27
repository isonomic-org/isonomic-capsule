// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The connection to a WalletConnect relay: JSON-RPC over a WebSocket.
//!
//! The address is the relay's with `auth` (the client's token, `auth`),
//! `projectId` and `ua` in its query. `irn_subscribe` and `irn_publish` go
//! out; `irn_subscription` comes in, and each is answered `true` so the
//! relay does not send it again. Only `wss://`, or `ws://` on this computer
//! for a stand-in, is taken.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::stream::{SplitSink, StreamExt};
use futures_util::SinkExt;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::WebSocketStream;

use crate::auth::ClientKey;
use crate::Error;

/// The relay WalletConnect runs.
pub const DEFAULT_RELAY: &str = "wss://relay.walletconnect.org";

/// What this client says it is, in the relay's `ua`.
const UA: &str = concat!("wc-2/rust-isonomic-", env!("CARGO_PKG_VERSION"), "/desktop");

/// A stream the WebSocket runs on: TCP, or TLS over TCP.
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

type Socket = WebSocketStream<Box<dyn Io>>;
type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>>;
type Sink = Arc<tokio::sync::Mutex<SplitSink<Socket, Message>>>;

/// A message the relay delivered on a topic this client subscribed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivered {
    pub topic: String,
    pub message: String,
    pub tag: u32,
}

/// An open connection to a relay.
pub struct Relay {
    sink: Sink,
    waiting: Waiting,
    delivered: mpsc::UnboundedReceiver<Delivered>,
    reader: AbortHandle,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// A JSON-RPC id: milliseconds and three random digits, as WalletConnect's
/// own clients make them, so a wallet written in JavaScript reads it whole.
pub fn rpc_id() -> u64 {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let entropy = crate::crypto::random::<2>().map_or(0, u16::from_le_bytes);
    ms * 1000 + u64::from(entropy % 1000)
}

/// Where `relay` is, if it is an address this client may use: `wss://`
/// anywhere, `ws://` only on this computer.
fn place(relay: &str) -> Result<(bool, String, u16), Error> {
    let wrong = || Error::NotSetUp(format!("the relay address {relay:?} can't be used"));
    let uri: Uri = relay.parse().map_err(|_| wrong())?;
    // An IPv6 address comes in brackets; it is connected to without them.
    let host = uri.host().ok_or_else(wrong)?;
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let tls = match uri.scheme_str() {
        Some("wss") => true,
        Some("ws") if ["127.0.0.1", "localhost", "::1"].contains(&host.as_str()) => false,
        _ => return Err(wrong()),
    };
    if uri.query().is_some() || relay.contains('@') {
        return Err(wrong());
    }
    let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
    Ok((tls, host, port))
}

async fn tls(host: &str, tcp: TcpStream) -> Result<Box<dyn Io>, Error> {
    use tokio_rustls::rustls::{self, pki_types::ServerName};
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Unreachable(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name =
        ServerName::try_from(host.to_string()).map_err(|e| Error::Unreachable(e.to_string()))?;
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let stream = connector.connect(name, tcp).await;
    Ok(Box::new(
        stream.map_err(|e| Error::Unreachable(e.to_string()))?,
    ))
}

impl Relay {
    /// Connect to `relay` for `project_id`, as `key`, at Unix time `now`.
    pub async fn connect(
        relay: &str,
        project_id: &str,
        key: &ClientKey,
        now: u64,
    ) -> Result<Self, Error> {
        let relay = relay.trim_end_matches('/');
        let (secure, host, port) = place(relay)?;
        let ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if project_id.is_empty() || !project_id.chars().all(ok) {
            return Err(Error::NotSetUp(
                "the WalletConnect project ID is not one".into(),
            ));
        }
        let token = key.token(relay, now)?;
        let address = format!("{relay}/?auth={token}&projectId={project_id}&ua={UA}");
        let request = address
            .into_client_request()
            .map_err(|e| Error::NotSetUp(e.to_string()))?;
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| Error::Unreachable(e.to_string()))?;
        let stream: Box<dyn Io> = match secure {
            true => tls(&host, tcp).await?,
            false => Box::new(tcp),
        };
        let (socket, _) = tokio_tungstenite::client_async(request, stream)
            .await
            .map_err(|e| match e {
                WsError::Http(answer) => Error::Refused(format!(
                    "the relay answered {} (is the project ID right?)",
                    answer.status()
                )),
                other => Error::Unreachable(other.to_string()),
            })?;
        let (sink, stream) = socket.split();
        let sink = Arc::new(tokio::sync::Mutex::new(sink));
        let waiting: Waiting = Arc::default();
        let (deliver, delivered) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read(
            stream,
            Arc::clone(&sink),
            Arc::clone(&waiting),
            deliver,
        ));
        Ok(Self {
            sink,
            waiting,
            delivered,
            reader: reader.abort_handle(),
        })
    }

    async fn send(sink: &Sink, value: &Value) -> Result<(), Error> {
        let text = value.to_string();
        let mut sink = sink.lock().await;
        let sent = sink.send(Message::Text(text.into())).await;
        sent.map_err(|e| Error::Unreachable(e.to_string()))
    }

    /// Ask the relay `method` with `params`, and give its result.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, Error> {
        let id = rpc_id();
        let (told, answer) = oneshot::channel();
        self.waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, told);
        let request = json!({"id": id, "jsonrpc": "2.0", "method": method, "params": params});
        if let Err(e) = Self::send(&self.sink, &request).await {
            self.waiting
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            return Err(e);
        }
        answer
            .await
            .unwrap_or_else(|_| Err(Error::Unreachable("the relay closed the connection".into())))
    }

    /// Have the relay deliver what is published on `topic`, and what it
    /// holds for it already. Gives the subscription's ID.
    pub async fn subscribe(&self, topic: &str) -> Result<String, Error> {
        let id = self
            .request("irn_subscribe", json!({"topic": topic}))
            .await?;
        let id = id
            .as_str()
            .ok_or_else(|| Error::Protocol("no subscription ID".into()))?;
        Ok(id.to_string())
    }

    /// Publish `message` on `topic`, for the relay to hold `ttl` seconds.
    pub async fn publish(&self, topic: &str, message: &str, opts: Opts) -> Result<(), Error> {
        let params = json!({
            "topic": topic,
            "message": message,
            "ttl": opts.ttl,
            "tag": opts.tag,
            "prompt": opts.prompt,
        });
        self.request("irn_publish", params).await.map(|_| ())
    }

    /// The next message delivered; `None` once the relay is gone.
    pub async fn next(&mut self) -> Option<Delivered> {
        self.delivered.recv().await
    }

    /// Close the connection.
    pub async fn close(self) {
        let _ = self.sink.lock().await.close().await;
    }
}

/// How the relay holds and labels a published message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opts {
    pub ttl: u64,
    pub tag: u32,
    /// The wallet's app is to be woken for it.
    pub prompt: bool,
}

async fn read(
    mut stream: futures_util::stream::SplitStream<Socket>,
    sink: Sink,
    waiting: Waiting,
    deliver: mpsc::UnboundedSender<Delivered>,
) {
    while let Some(Ok(frame)) = stream.next().await {
        let Message::Text(text) = frame else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if value["method"] == "irn_subscription" {
            let data = &value["params"]["data"];
            let got = (data["topic"].as_str(), data["message"].as_str());
            if let (Some(topic), Some(message)) = got {
                let tag = data["tag"].as_u64().unwrap_or_default() as u32;
                let _ = deliver.send(Delivered {
                    topic: topic.to_string(),
                    message: message.to_string(),
                    tag,
                });
            }
            let ack = json!({"id": value["id"], "jsonrpc": "2.0", "result": true});
            let _ = Relay::send(&sink, &ack).await;
            continue;
        }
        let Some(id) = value["id"].as_u64() else {
            continue;
        };
        let answer = match value.get("error") {
            Some(error) => Err(Error::Refused(format!(
                "the relay said no ({})",
                crate::shown(&error.to_string(), 200)
            ))),
            None => Ok(value["result"].clone()),
        };
        let told = waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        if let Some(told) = told {
            let _ = told.send(answer);
        }
    }
    // Gone: nothing waiting gets an answer now.
    for (_, told) in waiting.lock().unwrap_or_else(|p| p.into_inner()).drain() {
        let _ = told.send(Err(Error::Unreachable(
            "the relay closed the connection".into(),
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn only_wss_or_ws_on_this_computer_is_taken() {
        let at = |relay: &str| place(relay).ok();
        assert_eq!(
            at("wss://relay.example"),
            Some((true, "relay.example".into(), 443))
        );
        assert_eq!(
            at("ws://127.0.0.1:9000"),
            Some((false, "127.0.0.1".into(), 9000))
        );
        assert_eq!(at("ws://[::1]:9000"), Some((false, "::1".into(), 9000)));
        for wrong in [
            "ws://relay.example",
            "http://relay.example",
            "wss://user@relay.example",
            "wss://relay.example/?projectId=x",
        ] {
            assert_eq!(at(wrong), None, "{wrong}");
        }
    }
}
