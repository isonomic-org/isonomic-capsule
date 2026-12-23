// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Input over the host's bound for the session log (`MESSAGE_MAX`, 8 MiB
//! as JSON), as the engine's agents service answers it: a message or a
//! worded decision `bad_request`, a client tool list `invalid_tools`,
//! preset text `invalid_preset`. Nothing in the engine refuses it first
//! with another code. The wire's frame limit keeps such input from an
//! app's connection; this calls the service in-process. Hermetic: the
//! host's memory parts.

use agents::EngineAgents;
use broker::Agents;
use harness_core::{Concurrency, PresetId, ToolKind, ToolSpec, Value};
use harness_host::{AppKind, CreateOptions, MemoryHost, MESSAGE_MAX};
use isonomic_proto::agents::{
    ApprovalId, Block, DecideApproval, DecisionInput, PutPreset, RegisterClientTools, SendInput,
};
use isonomic_proto::{Call, Capabilities, ErrorCode, Manifest};

const CHAT: &str = "com.isonomic.chat";

fn manifest() -> Manifest {
    Manifest {
        id: CHAT.into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities::default(),
        schemas: vec![],
    }
}

#[test]
fn input_over_the_bound_answers_the_codes_the_interface_gives() {
    let m = MemoryHost::new();
    let chat = m.caller(&m.app_token(CHAT, AppKind::FirstParty));
    let create = m
        .host
        .create_session(&chat, &PresetId::from("chat"), CreateOptions::default());
    let session = m.block_on(create).unwrap();
    let agents = EngineAgents::new(m.host.clone(), m.store.clone(), None);
    let manifest = manifest();
    let code = |call: Call| match m.block_on(agents.answer(Some(&manifest), call)) {
        Err(e) => e.code,
        Ok(_) => panic!("taken"),
    };
    let long = "x".repeat(MESSAGE_MAX);

    let send = SendInput {
        user_action: None,
        session: session.clone(),
        content: vec![Block::text(long.as_str())],
        client_ref: None,
    };
    assert_eq!(code(Call::SessionsSend(send)), ErrorCode::BadRequest);
    let decide = DecideApproval {
        session: session.clone(),
        approval: ApprovalId::from("apv_0001"),
        decision: DecisionInput::Text(long.clone()),
        user_action: None,
        remember: None,
    };
    assert_eq!(code(Call::ApprovalsDecide(decide)), ErrorCode::BadRequest);
    let spec = ToolSpec {
        name: "insert_block".into(),
        description: long.clone(),
        input_schema: Value::object([("type", Value::from("object"))]),
        kind: ToolKind::Client,
        effects: vec![],
        concurrency: Concurrency::Serial,
        scope: None,
    };
    let tools = RegisterClientTools {
        session: session.clone(),
        specs: vec![spec],
    };
    assert_eq!(
        code(Call::ToolsRegisterClient(tools)),
        ErrorCode::InvalidTools
    );
    let preset = PutPreset {
        text: format!("id = \"big\"\n# {long}\n"),
    };
    assert_eq!(code(Call::PresetsPut(preset)), ErrorCode::InvalidPreset);
    // Nothing reached the session's log.
    assert!(m.model.requests.lock().unwrap().is_empty());
}
