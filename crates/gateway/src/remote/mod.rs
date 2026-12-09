// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One remote model provider, called with the person's key: list its
//! models, and stream a chat. The model protocol crate translates to and
//! from the provider's wire format; this module does the HTTP.
//!
//! The key is sent to the provider's own address and nowhere else:
//! redirects are never followed. Every message that leaves here has the
//! key cut out of it, should a provider ever quote it back. A reply's
//! event-stream lines and events are read only up to the bounds in
//! [`crate::reply_bounds`].

mod convert;

use std::collections::VecDeque;
use std::time::Duration;

use futures_util::StreamExt;
use isonomic_inference_core::{ChatChunk, ChatRequest};
use isonomic_model_protocol::{
    Chat, Delta, EmitOptions, ErrorKind, HubError, Messages, StreamDecoder, WireClient,
};
use isonomic_proto::providers::ProviderFormat;
use isonomic_provider::{ChatStream, GatewayError};
use serde::{Deserialize, Serialize};

use crate::remote_usage::UsageTap;

/// The messages format's version header and the version this engine
/// speaks. The wire format fixes the header's name, and a provider
/// refuses a request without it.
const MESSAGES_VERSION: (&str, &str) = ("anthropic-version", "2023-06-01");
/// The messages format's key header.
const MESSAGES_KEY: &str = "x-api-key";

/// How long a provider may take to accept a connection.
const CONNECT: Duration = Duration::from_secs(15);
/// How long a provider may go quiet: before it answers, and between the
/// pieces of a reply.
pub(crate) const QUIET: Duration = Duration::from_secs(120);
/// How long a reply that gave its finish reason may take to send what
/// follows it (the provider's usage, the closing frame) before it is
/// handed on whole.
const TAIL: Duration = Duration::from_secs(5);
/// How long a provider may take to list its models.
const LIST: Duration = Duration::from_secs(30);
/// The most of a model list or an error body that is read.
const BODY_LIMIT: usize = 8 << 20;
/// The most models kept from one provider.
pub(crate) const MAX_MODELS: usize = 2000;

/// One model a provider lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Listed {
    /// The provider's own id for it.
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) context_length: Option<u32>,
}

/// Why a provider call failed, in plain words for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal(pub(crate) String);

#[derive(Clone)]
pub(crate) struct Remote {
    format: ProviderFormat,
    /// The base address, without a trailing slash.
    base: String,
    key: String,
    http: reqwest::Client,
}

impl Remote {
    /// The HTTP client for the provider at `base`, which may go quiet for
    /// `quiet` ([`QUIET`] in the engine). One per provider, kept with it,
    /// so its calls share connections instead of each making its own.
    pub(crate) fn client(base: &str, quiet: Duration) -> reqwest::Client {
        let mut http = reqwest::Client::builder()
            // The key goes to the address the person gave, nowhere else.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT)
            .read_timeout(quiet);
        if base.starts_with("http://") {
            // A plain address is this computer's own: a proxy named in the
            // environment would be handed the key in the clear.
            http = http.no_proxy();
        }
        http.build()
            .expect("a client with these settings always builds")
    }

    /// Calls to the provider at `base` with `key`, through `http`, the
    /// provider's [`Remote::client`].
    pub(crate) fn on(
        format: ProviderFormat,
        base: &str,
        key: String,
        http: reqwest::Client,
    ) -> Self {
        Self {
            format,
            base: base.trim_end_matches('/').to_string(),
            key,
            http,
        }
    }

    /// The client its calls go through.
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let request = self.http.request(method, format!("{}{path}", self.base));
        match self.format {
            ProviderFormat::Messages => request
                .header(MESSAGES_KEY, &self.key)
                .header(MESSAGES_VERSION.0, MESSAGES_VERSION.1),
            _ => request.bearer_auth(&self.key),
        }
    }

    /// `text` without the key, should it be in there.
    fn scrub(&self, text: &str) -> String {
        match self.key.is_empty() {
            true => text.to_string(),
            false => text.replace(&self.key, "[key]"),
        }
    }

    /// A provider's error, in plain words.
    fn words(&self, error: &HubError) -> String {
        match error.kind {
            ErrorKind::Authentication | ErrorKind::PermissionDenied => {
                "The provider did not accept this key.".to_string()
            }
            ErrorKind::RateLimited => {
                "The provider is limiting requests on this key right now.".to_string()
            }
            ErrorKind::Overloaded => "The provider is overloaded right now.".to_string(),
            _ => format!("The provider answered: {}", self.scrub(&error.message)),
        }
    }

    fn decode_error(&self, status: u16, body: &[u8]) -> String {
        let error = match self.format {
            ProviderFormat::Messages => Messages::decode_error(Some(status), body),
            _ => Chat::decode_error(Some(status), body),
        };
        self.words(&error)
    }

    /// The models the provider offers this key.
    pub(crate) async fn models(&self) -> Result<Vec<Listed>, Refusal> {
        let unreachable = || Refusal("The provider could not be reached.".to_string());
        let request = self.request(reqwest::Method::GET, "/models").timeout(LIST);
        let request = match self.format {
            // The messages format lists in pages; one page of this size
            // holds every model.
            ProviderFormat::Messages => request.query(&[("limit", "1000")]),
            _ => request,
        };
        let response = request.send().await.map_err(|_| unreachable())?;
        let status = response.status();
        let body = read(response).await.map_err(|_| unreachable())?;
        if !status.is_success() {
            return Err(Refusal(self.decode_error(status.as_u16(), &body)));
        }
        let unreadable = || Refusal("The provider's list of models could not be read.".into());
        let value: serde_json::Value = serde_json::from_slice(&body).map_err(|_| unreadable())?;
        let data = value["data"].as_array().ok_or_else(unreadable)?;
        let text = |v: &serde_json::Value| {
            v.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .map(str::to_string)
        };
        let listed = data.iter().filter_map(|item| {
            let id = text(&item["id"])?;
            // A list that quotes the key back: a model whose id holds it is
            // left out (cut, the id would name nothing), and it is cut out
            // of a name. Both are saved and shown, and the key never is.
            if self.scrub(&id) != id {
                return None;
            }
            let name = text(&item["display_name"]).or_else(|| text(&item["name"]));
            Some(Listed {
                name: name.map_or_else(|| id.clone(), |name| self.scrub(&name)),
                id,
                context_length: item["context_length"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok()),
            })
        });
        Ok(listed.take(MAX_MODELS).collect())
    }

    /// Open a chat on the provider's model `model`. The usage the provider
    /// reports while it answers goes to `tap`.
    pub(crate) async fn chat(
        &self,
        model: &str,
        request: &ChatRequest,
        tap: UsageTap,
    ) -> Result<ChatStream, GatewayError> {
        match self.format {
            ProviderFormat::Messages => {
                self.open::<Messages>("/messages", model, request, tap)
                    .await
            }
            _ => {
                self.open::<Chat>("/chat/completions", model, request, tap)
                    .await
            }
        }
    }

    async fn open<W>(
        &self,
        path: &str,
        model: &str,
        request: &ChatRequest,
        tap: UsageTap,
    ) -> Result<ChatStream, GatewayError>
    where
        W: WireClient + 'static,
        W::Decoder: Send,
    {
        // The request body is built before anything is awaited: the emit
        // options are not `Send`.
        let body = {
            let conv = convert::conversation(model, request);
            let opts = EmitOptions {
                stream: true,
                ..EmitOptions::default()
            };
            let (body, _) = W::emit(&conv, &opts)
                .map_err(|e| GatewayError::Protocol(self.scrub(&e.to_string())))?;
            serde_json::to_vec(&body).map_err(|e| GatewayError::Protocol(e.to_string()))?
        };
        let response = self
            .request(reqwest::Method::POST, path)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .body(body)
            .send()
            .await
            .map_err(|e| GatewayError::Unavailable(unreachable_words(&e)))?;
        let status = response.status();
        if !status.is_success() {
            let body = read(response).await.unwrap_or_default();
            let words = self.decode_error(status.as_u16(), &body);
            return Err(GatewayError::Unavailable(words));
        }
        let state = Reading::<W> {
            bytes: Box::pin(response.bytes_stream()),
            decoder: StreamDecoder::new(crate::reply_bounds::decoder_limits()),
            ready: VecDeque::new(),
            failed: None,
            ended: false,
            stopped: false,
            remote: self.clone(),
            tap,
        };
        Ok(Box::pin(futures_util::stream::unfold(state, Reading::next)))
    }
}

fn unreachable_words(error: &reqwest::Error) -> String {
    match error.is_timeout() {
        true => "The provider took too long to answer.".to_string(),
        false => "The provider could not be reached.".to_string(),
    }
}

/// A response body, up to the limit.
async fn read(response: reqwest::Response) -> Result<Vec<u8>, ()> {
    let mut body = Vec::new();
    let mut bytes = response.bytes_stream();
    while let Some(chunk) = bytes.next().await {
        let chunk = chunk.map_err(|_| ())?;
        if body.len() + chunk.len() > BODY_LIMIT {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

type Bytes = std::pin::Pin<
    Box<dyn futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send>,
>;

/// A reply being read: bytes in, chunks out, one at a time.
struct Reading<W: WireClient> {
    bytes: Bytes,
    decoder: StreamDecoder<W>,
    /// Chunks decoded and not yet handed out.
    ready: VecDeque<ChatChunk>,
    /// What ended the reply early; handed out after `ready`.
    failed: Option<GatewayError>,
    ended: bool,
    /// The reply said why it stopped, so it is whole.
    stopped: bool,
    remote: Remote,
    /// Where the provider's usage goes.
    tap: UsageTap,
}

impl<W: WireClient> Reading<W> {
    async fn next(mut self) -> Option<(Result<ChatChunk, GatewayError>, Self)> {
        loop {
            if let Some(chunk) = self.ready.front() {
                // The chunk with the finish reason is the last one a
                // caller reads; what the provider sends after it (its
                // usage, in the chat format) is read first, briefly.
                if chunk.finish_reason.is_none() || self.ended {
                    let chunk = self.ready.pop_front().expect("just looked");
                    return Some((Ok(chunk), self));
                }
                let read = tokio::time::timeout(TAIL, self.read()).await;
                if !matches!(read, Ok(Ok(()))) {
                    // The reply gave its finish reason: it is whole.
                    self.ended = true;
                }
                continue;
            }
            if let Some(error) = self.failed.take() {
                return Some((Err(error), self));
            }
            if self.ended {
                return None;
            }
            if let Err(error) = self.read().await {
                self.failed = Some(error);
                self.ended = true;
            }
        }
    }

    /// Read the next bytes and decode what they complete.
    async fn read(&mut self) -> Result<(), GatewayError> {
        let protocol = |remote: &Remote, e: isonomic_model_protocol::ProtocolError| {
            match crate::reply_bounds::from_decoder(&e) {
                Some(over) => over.error(),
                None => GatewayError::Protocol(remote.scrub(&e.to_string())),
            }
        };
        let Some(next) = self.bytes.next().await else {
            self.ended = true;
            // A stream cut before it said why it stopped is an error, not
            // an answer that happens to be short. One that said so is whole,
            // with or without the format's closing frame.
            return match self.decoder.finish() {
                Err(_) if self.stopped => Ok(()),
                other => other.map_err(|e| protocol(&self.remote, e)),
            };
        };
        let bytes = next.map_err(|e| GatewayError::Unavailable(unreachable_words(&e)))?;
        let deltas = self
            .decoder
            .push(&bytes)
            .map_err(|e| protocol(&self.remote, e))?;
        for delta in deltas {
            if let Delta::Usage { usage } = &delta {
                self.tap.report(usage);
                continue;
            }
            match convert::chunk(delta) {
                Ok(Some(chunk)) => {
                    self.stopped |= chunk.finish_reason.is_some();
                    self.ready.push_back(chunk);
                }
                Ok(None) => {}
                Err(message) => {
                    let message = self.remote.scrub(&message);
                    let words = format!("The provider answered: {message}");
                    return Err(GatewayError::Unavailable(words));
                }
            }
        }
        if self.decoder.is_done() {
            self.ended = true;
        }
        Ok(())
    }
}
