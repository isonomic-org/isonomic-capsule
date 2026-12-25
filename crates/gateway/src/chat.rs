// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A chat or embeddings request through the gateway: a remote model's
//! provider, or a local model's worker.

use isonomic_inference_core::{Capability, ChatMessage, ChatRequest, ReasoningChoice};
use isonomic_llama::ServerMode;
use isonomic_proto::auth::Caller;
use isonomic_proto::models::{Role, StreamRequest};
use isonomic_proto::WireError;
use isonomic_provider::{ChatStream, InferenceProvider};

use crate::{failure, reply_bounds, tools, Gateway, UsageKey, UsageTap};

impl Gateway {
    /// Open a chat stream: choose, check memory, start the worker if need
    /// be, send the request. The model's id comes back with the stream. A
    /// remote model's usage is counted to the caller's app and the request's
    /// project.
    pub async fn chat(
        &self,
        caller: Caller<'_>,
        request: StreamRequest,
    ) -> Result<(String, ChatStream), WireError> {
        let key = Some(UsageKey::of_request(caller, &request));
        let (id, stream, _) = self.chat_metered(caller, request, key).await?;
        Ok((id, stream))
    }

    /// [`Gateway::chat`], with the remote usage counted to `key` (to none
    /// for `None`) and handed back as it is read.
    pub async fn chat_metered(
        &self,
        caller: Caller<'_>,
        request: StreamRequest,
        key: Option<UsageKey>,
    ) -> Result<(String, ChatStream, UsageTap), WireError> {
        let tap = UsageTap::default();
        if let Some(model) = request.model.clone() {
            let meter = (key, tap.clone());
            if let Some(opened) = self
                .remote_chat(caller, &model, request.clone(), meter)
                .await
            {
                return opened.map(|(id, stream)| (id, reply_bounds::bounded(stream), tap));
            }
        }
        let entry = self.choose(caller, request.model.as_deref(), Capability::Chat)?;
        self.admit(entry)?;
        let worker = self.worker(entry, ServerMode::Chat)?;
        let id = entry.meta.id.as_str().to_string();
        let chat = chat_request(id.clone(), request)?;
        let stream = worker.chat(chat).await;
        self.unless_gone(&id, &worker).await?;
        Ok((id, reply_bounds::bounded(stream.map_err(failure)?), tap))
    }

    /// Embed every input, in order.
    pub async fn embed(
        &self,
        caller: Caller<'_>,
        named: Option<&str>,
        input: Vec<String>,
    ) -> Result<(String, Vec<Vec<f32>>), WireError> {
        if let Some(model) = named {
            self.local_only(caller, model, "it does not make embeddings")?;
        }
        let entry = self.choose(caller, named, Capability::Embeddings)?;
        self.admit(entry)?;
        let worker = self.worker(entry, ServerMode::Embedding)?;
        let id = entry.meta.id.as_str().to_string();
        let request = isonomic_inference_core::EmbedRequest {
            model: Some(id.clone()),
            input,
        };
        let embeddings = worker.embeddings(request).await;
        self.unless_gone(&id, &worker).await?;
        Ok((id, embeddings.map_err(failure)?.vectors))
    }
}

/// A stream request as the inference layer takes it, for the model `id`.
pub(crate) fn chat_request(id: String, request: StreamRequest) -> Result<ChatRequest, WireError> {
    Ok(ChatRequest {
        model: Some(id),
        messages: request.messages.into_iter().map(message).collect(),
        temperature: request.temperature,
        max_tokens: request.max_tokens,
        reasoning: request.reasoning.map(|on| match on {
            true => ReasoningChoice::On,
            false => ReasoningChoice::Off,
        }),
        tools: tools::offered(request.tools)?,
        ..ChatRequest::default()
    })
}

fn message(m: isonomic_proto::models::Message) -> ChatMessage {
    let role = match m.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    ChatMessage {
        role: role.to_string(),
        content: m.content,
        tool_calls: m.tool_calls.into_iter().map(tools::call).collect(),
        tool_call_id: m.tool_call_id,
    }
}
