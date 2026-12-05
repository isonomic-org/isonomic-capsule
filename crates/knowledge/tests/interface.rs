// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Search, the proposed `knowledge` wire interface (its JSON is the
//! contract the SDK will carry) and the agent tools.

use std::sync::Arc;

use capsule_core::ManualClock;
use harness_core::{AppId, Block as Content, CallId, SessionId, ToolOutcome, Value};
use harness_tools::{ToolCtx, ToolOutput};
use knowledge::wire::{Access, Call, Code, Reply, Wire};
use knowledge::{Block, Document, Inline, KnowledgeBase};
use serde_json::json;

fn doc(title: &str, text: &str) -> Document {
    Document::new(
        title,
        vec![Block::Paragraph {
            content: vec![Inline::plain(text)],
        }],
    )
}

fn kb() -> (tempfile::TempDir, Arc<KnowledgeBase>) {
    let dir = tempfile::tempdir().unwrap();
    let (kb, _) = KnowledgeBase::open(dir.path(), Arc::new(ManualClock::at(1_000))).unwrap();
    (dir, Arc::new(kb))
}

#[test]
fn search_ranks_titles_first_and_marks_the_words() {
    let (_dir, kb) = kb();
    let body = kb
        .put(
            None,
            None,
            doc("Notes", "The invoice template lives in the shared folder."),
        )
        .unwrap();
    let title = kb
        .put(
            None,
            None,
            doc("Invoice process", "Who sends what, and when."),
        )
        .unwrap();
    kb.put(None, None, doc("Unrelated", "Nothing to see."))
        .unwrap();

    let hits = kb.search("invoice", None).unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, vec![title.id.as_str(), body.id.as_str()]);
    assert!(hits[0].score > hits[1].score);
    let snippet = &hits[1].snippet;
    let [start, end] = hits[1].highlights[0];
    assert_eq!(&snippet[start..end], "invoice", "{snippet}");

    // Stems, prefixes, accents and every word required.
    assert_eq!(kb.search("invoices", None).unwrap().len(), 2);
    assert_eq!(kb.search("templ", None).unwrap().len(), 1);
    assert_eq!(kb.search("invoice nothing", None).unwrap().len(), 0);
    kb.put(None, None, doc("Café menu", "Crème brûlée"))
        .unwrap();
    assert_eq!(kb.search("creme brulee", None).unwrap().len(), 1);
    assert_eq!(kb.search("cafe", None).unwrap().len(), 1);
    // Operators are words, and nothing typed breaks the query.
    for q in ["\"", "NEAR(", "a OR", "*", "title:x", "-", ""] {
        kb.search(q, None).unwrap();
    }
    assert_eq!(kb.search("invoice", Some(1)).unwrap().len(), 1);
}

#[test]
fn a_changed_document_is_found_by_its_new_words_only() {
    let (_dir, kb) = kb();
    let id = kb.put(None, None, doc("T", "apples")).unwrap().id;
    kb.put(Some(&id), None, doc("T", "pears")).unwrap();
    assert!(kb.search("apples", None).unwrap().is_empty());
    assert_eq!(kb.search("pears", None).unwrap()[0].revision, 2);
}

#[test]
fn calls_and_replies_have_the_proposed_shape() {
    let call: Call = serde_json::from_value(json!({
        "method": "knowledge.search",
        "params": {"query": "invoice", "limit": 5}
    }))
    .unwrap();
    assert_eq!(call.method(), "knowledge.search");
    let list: Call = serde_json::from_value(json!({"method": "knowledge.list"})).unwrap();
    assert_eq!(list, Call::List);
    let get: Call = serde_json::from_value(json!({
        "method": "knowledge.get", "params": {"id": "kb_0123456789abcdef"}
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&get).unwrap(),
        json!({"method": "knowledge.get", "params": {"id": "kb_0123456789abcdef", "form": "both"}})
    );
    let put: Call = serde_json::from_value(json!({
        "method": "knowledge.put",
        "params": {
            "base_revision": 3,
            "id": "kb_0123456789abcdef",
            "document": {
                "format": "com.isonomic.editor", "version": 1, "title": "T",
                "blocks": [{"type": "paragraph", "content": [{"text": "hi", "marks": ["bold"]}]}]
            }
        }
    }))
    .unwrap();
    assert!(put.writes());
    for method in ["knowledge.put_markdown", "knowledge.delete"] {
        let params = json!({"id": "kb_0123456789abcdef", "markdown": "x"});
        let call: Call = match method {
            "knowledge.delete" => serde_json::from_value(
                json!({"method": method, "params": {"id": "kb_0123456789abcdef"}}),
            ),
            _ => serde_json::from_value(json!({"method": method, "params": params})),
        }
        .unwrap();
        assert_eq!(call.method(), method);
    }
}

#[tokio::test]
async fn the_wire_answers_and_checks_access() {
    let (_dir, kb) = kb();
    let wire = Wire(Arc::clone(&kb));
    let saved = match wire
        .call(
            Access::Shell,
            serde_json::from_value(json!({
                "method": "knowledge.put_markdown",
                "params": {"markdown": "---\ntitle: Hours\n---\n\nOpen **nine** to five.\n"}
            }))
            .unwrap(),
        )
        .await
        .unwrap()
    {
        Reply::KnowledgeSaved(s) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        serde_json::to_value(Reply::KnowledgeSaved(saved.clone())).unwrap(),
        json!({"knowledge_saved": {"id": saved.id, "title": "Hours", "revision": 1, "updated_at": 1000}})
    );

    let get = serde_json::from_value(json!({
        "method": "knowledge.get", "params": {"id": saved.id, "form": "markdown"}
    }))
    .unwrap();
    let reply = wire.call(Access::App { write: false }, get).await.unwrap();
    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        json!({"knowledge_document": {
            "id": saved.id, "title": "Hours", "revision": 1, "updated_at": 1000,
            "markdown": "---\ntitle: Hours\n---\n\nOpen **nine** to five.\n"
        }})
    );

    let search = |q: &str| {
        serde_json::from_value::<Call>(
            json!({"method": "knowledge.search", "params": {"query": q}}),
        )
        .unwrap()
    };
    match wire
        .call(Access::App { write: false }, search("nine"))
        .await
        .unwrap()
    {
        Reply::KnowledgeHits(hits) => assert_eq!(hits[0].id, saved.id),
        other => panic!("{other:?}"),
    }

    // A reader cannot write; an app without the capability cannot read.
    let delete: Call =
        serde_json::from_value(json!({"method": "knowledge.delete", "params": {"id": saved.id}}))
            .unwrap();
    let refused = wire
        .call(Access::App { write: false }, delete.clone())
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::CapabilityDenied);
    let refused = wire.call(Access::None, search("nine")).await.unwrap_err();
    assert_eq!(refused.code, Code::CapabilityDenied);

    // A stale save says which revision is current.
    let stale: Call = serde_json::from_value(json!({
        "method": "knowledge.put_markdown",
        "params": {"id": saved.id, "base_revision": 7, "markdown": "x"}
    }))
    .unwrap();
    let error = wire
        .call(Access::App { write: true }, stale)
        .await
        .unwrap_err();
    assert_eq!(
        serde_json::to_value(&error).unwrap()["code"],
        json!("revision_conflict")
    );
    assert_eq!(error.current_revision, Some(1));

    let bad: Call = serde_json::from_value(json!({
        "method": "knowledge.put",
        "params": {"document": {"format": "com.isonomic.editor", "version": 1, "title": "", "blocks": []}}
    }))
    .unwrap();
    let error = wire.call(Access::Shell, bad).await.unwrap_err();
    assert_eq!(error.code, Code::InvalidDocument);

    match wire
        .call(Access::App { write: true }, delete)
        .await
        .unwrap()
    {
        Reply::KnowledgeDeleted { id } => assert_eq!(id, saved.id),
        other => panic!("{other:?}"),
    }
    match wire.call(Access::Shell, Call::List).await.unwrap() {
        Reply::KnowledgeDocuments(list) => assert!(list.is_empty()),
        other => panic!("{other:?}"),
    }
}

fn cx() -> ToolCtx {
    ToolCtx {
        session: SessionId::from("ses_0001"),
        app: AppId::from("chat"),
        call: CallId::from("cal_0001"),
        now: 0,
        child: None,
    }
}

fn text(out: ToolOutput) -> (ToolOutcome, String) {
    match out {
        ToolOutput::Done(done) => (
            done.outcome,
            done.content
                .iter()
                .filter_map(|b| match b {
                    Content::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .collect(),
        ),
        ToolOutput::Ask(q) => panic!("unexpected question {q:?}"),
    }
}

#[tokio::test]
async fn agents_search_and_read_the_shadow() {
    let (_dir, kb) = kb();
    let id = kb
        .put(
            None,
            None,
            doc("Wi-Fi", "The guest password is on the fridge."),
        )
        .unwrap()
        .id;
    let tools = knowledge::tools::tools(Arc::clone(&kb));
    let names: Vec<String> = tools.iter().map(|t| t.spec().name).collect();
    assert_eq!(names, ["knowledge_search", "knowledge_read"]);

    let input = Value::object([("query", Value::from("guest password"))]);
    let (outcome, found) = text(tools[0].call(&input, &cx()).await);
    assert_eq!(outcome, ToolOutcome::Ok);
    assert!(
        found.starts_with(&format!("- Wi-Fi (id {id}): ")),
        "{found}"
    );

    let input = Value::object([("id", Value::from(id.as_str()))]);
    let (outcome, read) = text(tools[1].call(&input, &cx()).await);
    assert_eq!(outcome, ToolOutcome::Ok);
    assert_eq!(read, kb.get(&id).unwrap().markdown);

    let (outcome, _) = text(
        tools[0]
            .call(&Value::object([("query", Value::from("zebra"))]), &cx())
            .await,
    );
    assert_eq!(outcome, ToolOutcome::Ok);
    let (outcome, _) = text(tools[0].call(&Value::Null, &cx()).await);
    assert_eq!(outcome, ToolOutcome::Error);
    let missing = Value::object([("id", Value::from("kb_0000000000000000"))]);
    let (outcome, said) = text(tools[1].call(&missing, &cx()).await);
    assert_eq!(
        (outcome, said.as_str()),
        (ToolOutcome::Error, "There is no document with that id.")
    );
}
