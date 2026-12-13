// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Streamed tool-call fragments joined into whole calls. Fragments with the
//! same index belong to one call; the first names it, the rest append to
//! its arguments. A fragment with no index of its own cannot occur in the
//! chunk type, so calls are keyed by index alone. Kept to this one type so
//! the inference library's own joiner can replace it.
//!
//! What it holds is bounded, local model or remote: the number of calls,
//! each call's argument text and its name (see `gateway::reply_bounds`).
//! A reply past a bound fails its turn with [`too_large`].

use std::collections::BTreeMap;

use gateway::reply_bounds::{Over, ARGUMENT_BYTES, TOOL_CALLS, TOOL_NAME_BYTES};
use harness_core::ErrorInfo;
use isonomic_inference_core::ToolCallDelta;

/// A reply larger than the engine accepts. Not transient: the same step
/// would most likely bring the same reply, so the turn fails rather than
/// being tried again.
pub(crate) fn too_large(message: impl Into<String>) -> ErrorInfo {
    ErrorInfo::new("model.too_large", message)
}

#[derive(Debug, Default)]
pub(crate) struct ToolCalls {
    calls: BTreeMap<u32, (String, String)>,
}

impl ToolCalls {
    /// Add one fragment, or say which bound it goes past. Nothing past a
    /// bound is kept.
    pub(crate) fn push(&mut self, delta: ToolCallDelta) -> Result<(), Over> {
        if !self.calls.contains_key(&delta.index) && self.calls.len() >= TOOL_CALLS {
            return Err(Over::CALLS);
        }
        let name = delta.name.filter(|n| !n.is_empty());
        if name.as_ref().is_some_and(|n| n.len() > TOOL_NAME_BYTES) {
            return Err(Over::NAME);
        }
        let call = self.calls.entry(delta.index).or_default();
        if call.1.len() + delta.arguments.len() > ARGUMENT_BYTES {
            return Err(Over::ARGUMENTS);
        }
        if let Some(name) = name {
            call.0 = name;
        }
        call.1.push_str(&delta.arguments);
        Ok(())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// Each call's tool and arguments, in index order. An empty argument
    /// text is an empty object.
    pub(crate) fn finish(self) -> Vec<(String, String)> {
        self.calls
            .into_values()
            .map(|(tool, args)| {
                let args = if args.trim().is_empty() {
                    "{}".to_string()
                } else {
                    args
                };
                (tool, args)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(index: u32, name: Option<&str>, args: &str) -> ToolCallDelta {
        ToolCallDelta {
            index,
            id: name.map(|_| format!("call_{index}")),
            name: name.map(str::to_string),
            arguments: args.to_string(),
        }
    }

    #[test]
    fn interleaved_fragments_join_by_index() {
        let mut calls = ToolCalls::default();
        for delta in [
            d(0, Some("read_file"), ""),
            d(0, None, "{\"pa"),
            d(1, Some("list_dir"), "{\"dir"),
            d(0, None, "th\":\"a.txt\"}"),
            d(1, None, "\":\".\"}"),
            d(2, Some("now"), ""),
        ] {
            calls.push(delta).unwrap();
        }
        assert_eq!(
            calls.finish(),
            [
                ("read_file".to_string(), r#"{"path":"a.txt"}"#.to_string()),
                ("list_dir".to_string(), r#"{"dir":"."}"#.to_string()),
                ("now".to_string(), "{}".to_string()),
            ]
        );
    }

    #[test]
    fn calls_names_and_arguments_stop_at_their_bounds() {
        let mut calls = ToolCalls::default();
        for index in 0..TOOL_CALLS as u32 {
            calls.push(d(index, Some("t"), "")).unwrap();
        }
        let next = TOOL_CALLS as u32;
        assert_eq!(calls.push(d(next, Some("t"), "")), Err(Over::CALLS));
        assert_eq!(calls.calls.len(), TOOL_CALLS);

        let mut calls = ToolCalls::default();
        let long = "n".repeat(TOOL_NAME_BYTES + 1);
        assert_eq!(calls.push(d(0, Some(&long), "")), Err(Over::NAME));
        assert!(calls.is_empty());

        calls
            .push(d(0, Some("t"), &"x".repeat(ARGUMENT_BYTES)))
            .unwrap();
        assert_eq!(calls.push(d(0, None, "x")), Err(Over::ARGUMENTS));
        assert_eq!(calls.calls[&0].1.len(), ARGUMENT_BYTES);
    }
}
