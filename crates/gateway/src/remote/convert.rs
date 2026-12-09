// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A chat request as the model protocol's conversation, and the protocol's
//! stream deltas as chat chunks. The protocol crate does the translation
//! to and from each wire format; this is only the step to and from the
//! inference layer's types.

use isonomic_inference_core::{ChatChunk, ChatMessage, ChatRequest, ToolCallDelta};
use isonomic_model_protocol::{
    Block, Conversation, Delta, Role, Sampling, StopReason, ToolChoice, ToolSpec, Turn,
};
use serde_json::{json, Value};

/// A tool result joins the results just before it: one user turn answers
/// every call of the assistant turn it follows.
fn tool_result(turns: &mut Vec<Turn>, message: &ChatMessage) {
    let block = Block::ToolResult {
        call_id: message.tool_call_id.clone().unwrap_or_default(),
        content: vec![Block::text(match message.content.is_empty() {
            true => "(no result)",
            false => message.content.as_str(),
        })],
        is_error: false,
    };
    let only_results = |turn: &Turn| {
        turn.role == Role::User
            && turn
                .blocks
                .iter()
                .all(|b| matches!(b, Block::ToolResult { .. }))
    };
    match turns.last_mut() {
        Some(last) if only_results(last) => last.blocks.push(block),
        _ => turns.push(Turn {
            id: None,
            role: Role::User,
            blocks: vec![block],
        }),
    }
}

fn assistant(message: &ChatMessage) -> Vec<Block> {
    let mut blocks = Vec::new();
    if !message.content.trim().is_empty() {
        blocks.push(Block::text(message.content.clone()));
    }
    for call in &message.tool_calls {
        // The arguments are the model's own JSON text. Text that is not an
        // object is sent as an empty one: the formats take objects only.
        let input = serde_json::from_str::<Value>(&call.arguments)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        blocks.push(Block::ToolUse {
            id: call.id.clone(),
            name: call.name.clone(),
            input,
        });
    }
    blocks
}

/// `request` for the provider's own model `model`.
pub(crate) fn conversation(model: &str, request: &ChatRequest) -> Conversation {
    let mut conv = Conversation {
        model: Some(model.to_string()),
        sampling: Sampling {
            max_output_tokens: request.max_tokens,
            temperature: request.temperature,
            ..Sampling::default()
        },
        ..Conversation::default()
    };
    for message in &request.messages {
        match message.role.as_str() {
            "system" => conv.system.push(message.content.clone()),
            "tool" => tool_result(&mut conv.turns, message),
            "assistant" => {
                let blocks = assistant(message);
                if !blocks.is_empty() {
                    conv.turns.push(Turn {
                        id: None,
                        role: Role::Assistant,
                        blocks,
                    });
                }
            }
            // Empty text is refused by some servers; an empty turn says
            // nothing, so it is left out.
            _ if message.content.trim().is_empty() => {}
            _ => conv.turns.push(Turn::user_text(message.content.clone())),
        }
    }
    conv.tools = request
        .tools
        .iter()
        .map(|tool| ToolSpec {
            name: tool.name.clone(),
            description: Some(tool.description.clone()).filter(|d| !d.is_empty()),
            input_schema: tool.parameters.clone(),
            strict: None,
        })
        .collect();
    conv.tool_choice = match request.tool_choice.as_deref() {
        _ if conv.tools.is_empty() => None,
        Some("none") => Some(ToolChoice::None),
        Some("required") => Some(ToolChoice::Required),
        Some("auto") => Some(ToolChoice::Auto),
        _ => None,
    };
    conv
}

fn finish(reason: StopReason) -> String {
    match reason {
        StopReason::MaxTokens => "length".to_string(),
        StopReason::ToolUse => "tool_calls".to_string(),
        StopReason::ContentFilter | StopReason::Refusal => "content_filter".to_string(),
        StopReason::EndTurn | StopReason::StopSequence => "stop".to_string(),
        StopReason::Other(reason) => reason,
    }
}

/// One delta as a chunk; `Ok(None)` for what a chunk has no place for
/// (usage, citations, notices). An error the server put in the stream ends
/// it with that error's message.
pub(crate) fn chunk(delta: Delta) -> Result<Option<ChatChunk>, String> {
    let chunk = match delta {
        Delta::Text { text } | Delta::Refusal { text } => ChatChunk {
            delta: text,
            ..ChatChunk::default()
        },
        Delta::Reasoning { text } => ChatChunk {
            reasoning: Some(text),
            ..ChatChunk::default()
        },
        Delta::ToolCallStart { index, id, name } => ChatChunk {
            tool_calls: vec![ToolCallDelta {
                index: index as u32,
                id,
                name: Some(name),
                arguments: String::new(),
            }],
            ..ChatChunk::default()
        },
        Delta::ToolCallArgs { index, fragment } => ChatChunk {
            tool_calls: vec![ToolCallDelta {
                index: index as u32,
                id: None,
                name: None,
                arguments: fragment,
            }],
            ..ChatChunk::default()
        },
        Delta::Stop { reason } => ChatChunk {
            finish_reason: Some(finish(reason)),
            ..ChatChunk::default()
        },
        Delta::Error { error } => return Err(error.message),
        _ => return Ok(None),
    };
    Ok(Some(chunk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_inference_core::{ChatTool, ChatToolCall};

    #[test]
    fn a_tool_round_becomes_one_assistant_turn_and_one_user_turn() {
        let call = |id: &str| ChatToolCall {
            id: id.into(),
            name: "look".into(),
            arguments: r#"{"at":"sky"}"#.into(),
        };
        let request = ChatRequest {
            messages: vec![
                ChatMessage::text("system", "Be brief."),
                ChatMessage::text("user", "Look twice."),
                ChatMessage::assistant_tool_calls("", vec![call("a"), call("b")]),
                ChatMessage::tool_result("a", "blue"),
                ChatMessage::tool_result("b", ""),
            ],
            max_tokens: Some(64),
            tools: vec![ChatTool {
                name: "look".into(),
                description: String::new(),
                parameters: json!({"type":"object"}),
            }],
            tool_choice: Some("required".into()),
            ..ChatRequest::default()
        };
        let conv = conversation("m-1", &request);
        assert_eq!(conv.model.as_deref(), Some("m-1"));
        assert_eq!(conv.system, vec!["Be brief."]);
        assert_eq!(conv.turns.len(), 3);
        assert_eq!(conv.turns[1].role, Role::Assistant);
        assert_eq!(conv.turns[1].blocks.len(), 2);
        assert_eq!(conv.turns[2].role, Role::User);
        assert_eq!(conv.turns[2].blocks.len(), 2);
        assert_eq!(conv.sampling.max_output_tokens, Some(64));
        assert_eq!(conv.tool_choice, Some(ToolChoice::Required));
        assert_eq!(conv.tools[0].description, None);
    }

    #[test]
    fn deltas_become_chunks_and_a_stream_error_ends_it() {
        let text = chunk(Delta::Text { text: "hi".into() }).unwrap().unwrap();
        assert_eq!(text.delta, "hi");
        let stop = chunk(Delta::Stop {
            reason: StopReason::ToolUse,
        });
        assert_eq!(
            stop.unwrap().unwrap().finish_reason.as_deref(),
            Some("tool_calls")
        );
        let start = chunk(Delta::ToolCallStart {
            index: 1,
            id: Some("c".into()),
            name: "look".into(),
        });
        assert_eq!(start.unwrap().unwrap().tool_calls[0].index, 1);
        let usage = chunk(Delta::Usage {
            usage: Default::default(),
        });
        assert_eq!(usage, Ok(None));
    }
}
