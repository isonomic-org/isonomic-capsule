// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The facts files and makers: the built-in ones are valid and describe
//! only catalogue entries, and a malformed one is refused.

use super::*;
use crate::catalogue::{Address, Catalogue};

const MAKERS_TEXT: &str = r#"{"version": 1, "makers": [
    {"id": "group", "name": "Group", "logo": {"permission": "open_terms"}},
    {"id": "lab", "name": "Lab", "parent": "group", "links": {"website": "https://lab.example"},
     "logo": {"permission": "granted", "terms": "https://lab.example/brand"}}]}"#;

fn facts(key: &str, extra: &str) -> String {
    format!(
        r#"{{"version": 1, "key": "{key}", "maker": "lab", "kind": "official",
            "category": "Productivity", "about": "Read and change notes",
            "description": "The lab's own server."{extra}}}"#
    )
}

fn refused(text: &str) -> String {
    Facts::parse(&[("docs.json", text)], MAKERS_TEXT).unwrap_err()
}

#[test]
fn the_built_in_facts_are_valid_and_each_for_an_entry() {
    let built = Catalogue::builtin();
    let keys: Vec<&str> = built.facts().keys().collect();
    assert!(keys.len() >= 80, "{} facts", keys.len());
    for key in keys {
        let facts = built.facts().of(key).unwrap();
        assert!(built.get(key).is_some(), "{key}");
        assert!(built.facts().maker(&facts.maker).is_some(), "{key}");
    }
}

#[test]
fn a_listed_entry_always_has_facts_and_one_without_is_not_listed() {
    let built = Catalogue::builtin();
    let listed = built.listing();
    let with_facts = built.facts().keys().count();
    assert_eq!(listed.len(), with_facts, "every entry with facts is listed");
    for item in &listed {
        assert_eq!(built.facts().of(&item.entry.key), Some(&item.facts));
    }
    // Most entries have no facts yet; they are kept, and not listed.
    let hidden = built
        .entries()
        .iter()
        .find(|e| built.facts().of(&e.key).is_none())
        .unwrap();
    assert!(listed.iter().all(|l| l.entry.key != hidden.key));
}

#[test]
fn the_addresses_match_the_makers_docs() {
    let built = Catalogue::builtin();
    let url = |key: &str| match &built.get(key).unwrap().server {
        Address::Url(url) => url.clone(),
        Address::Regions(regions) => regions[0].url.clone(),
        Address::Template(_) => panic!("{key} is a template"),
    };
    for (key, address) in [
        ("cloudflare", "https://mcp.cloudflare.com/mcp"),
        ("netlify", "https://mcp.netlify.com/mcp"),
        ("datadog", "https://mcp.datadoghq.com/v1/mcp"),
        ("firecrawl", "https://mcp.firecrawl.dev/v2/mcp"),
        ("make", "https://mcp.make.com/v2"),
        ("zapier", "https://mcp.zapier.com/api/v1/connect"),
        ("raindrop-io", "https://api.raindrop.io/rest/v2/ai/mcp"),
        ("paypal", "https://mcp.paypal.com/http"),
        ("shopify", "https://mcp.shopify.com"),
        ("xero", "https://api.xero.com/mcp/v1"),
        ("ramp", "https://mcp.ramp.com/mcp"),
        (
            "plaid-developer-tools",
            "https://api.dashboard.plaid.com/mcp/",
        ),
        ("excalidraw", "https://mcp.excalidraw.com"),
    ] {
        assert_eq!(url(key), address, "{key}");
        // An address not yet checked with its server is offered as
        // coming soon.
        assert!(built.get(key).unwrap().unchecked, "{key}");
    }
}

#[test]
fn the_windows_keys_name_the_products() {
    let built = Catalogue::builtin();
    let atlassian = &built.get("atlassian").unwrap().server;
    for key in ["jira", "confluence", "bitbucket", "loom"] {
        assert_eq!(&built.get(key).unwrap().server, atlassian, "{key}");
        assert!(built.facts().of(key).is_some(), "{key}");
        // A new entry, so not checked yet, though its server is.
        assert!(built.get(key).unwrap().unchecked, "{key}");
    }
    for key in ["grafana", "hugging-face"] {
        assert!(built.facts().of(key).is_some(), "{key}");
    }
}

#[test]
fn a_well_formed_file_reads_with_its_maker() {
    let extra = r#", "sign_in_note": "Sign in with a lab account.", "links": {"docs": "https://lab.example/docs"},
        "product_logo": {"permission": "granted"}"#;
    let facts = Facts::parse(&[("docs.json", &facts("docs", extra))], MAKERS_TEXT).unwrap();
    let docs = facts.of("docs").unwrap();
    assert_eq!(
        docs.links.typed().collect::<Vec<_>>(),
        [("docs", "https://lab.example/docs")]
    );
    let lab = facts.maker("lab").unwrap();
    assert_eq!(lab.parent.as_deref(), Some("group"));
}

#[test]
fn a_malformed_file_is_refused() {
    let long = "a".repeat(ABOUT_CHARS + 1);
    let cases = [
        (facts("docs", r#", "kind": "x""#), "duplicate field"),
        (facts("docs", r#", "colour": "red""#), "unknown field"),
        (
            facts("docs", "").replace("Productivity", "Gardening"),
            "category",
        ),
        (
            facts("docs", "").replace("\"lab\"", "\"nobody\""),
            "no such maker",
        ),
        (facts("docs", r#", "sign_in": "browser""#), "unknown field"),
        (facts("docs", r#", "status": "maybe""#), "status"),
        (facts("docs", r#", "reads": [" "]"#), "never blank"),
        (
            facts("docs", r#", "links": {"docs": "http://lab.example"}"#),
            "https",
        ),
        (
            facts("docs", "").replace("Read and change notes", &long),
            "about",
        ),
        (facts("notes", ""), "holds the facts of notes"),
    ];
    for (text, wanted) in cases {
        let error = refused(&text);
        assert!(error.contains(wanted), "{wanted}: {error}");
    }
}

#[test]
fn a_maker_with_an_unknown_parent_is_refused() {
    let makers = MAKERS_TEXT.replace("\"parent\": \"group\"", "\"parent\": \"nobody\"");
    let error = Facts::parse(&[], &makers).unwrap_err();
    assert!(error.contains("no such parent"), "{error}");
}

#[test]
fn facts_need_an_entry_with_a_fixed_address() {
    let docs = Facts::parse(&[("docs.json", &facts("docs", ""))], MAKERS_TEXT).unwrap();
    let error = Catalogue::empty().with_facts(docs.clone()).unwrap_err();
    assert!(error.contains("facts for no catalogue entry"), "{error}");
    let template = r#"{"version": 1, "entries": [{"key": "docs", "name": "Docs", "vendor": "Lab",
        "server": {"template": {"variants": ["https://{account}.docs.example/mcp"],
        "parts": [{"name": "account", "kind": "host_label", "pattern": "[a-z]{1,20}"}]}},
        "transport": "http", "auth": {"kind": "register"}}]}"#;
    let catalogue = Catalogue::parse(&[("t.json", template)]).unwrap();
    let error = catalogue.with_facts(docs).unwrap_err();
    assert!(error.contains("template"), "{error}");
}
