// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The built-in data files, the checks on an entry, and lookup.

use super::*;

fn remote(url: &str) -> Server {
    Server::Remote { url: url.into() }
}

fn one(entry: &str) -> Result<Catalogue, String> {
    let text = format!(r#"{{"version": 1, "entries": [{entry}]}}"#);
    Catalogue::parse(&[("test.json", &text)])
}

fn entry(key: &str, url: &str, auth: &str) -> String {
    format!(
        r#"{{"key": "{key}", "name": "Notes", "vendor": "Notes Inc", "server": {{"url": "{url}"}},
            "transport": "http", "auth": {auth}}}"#
    )
}

const REGISTER: &str = r#"{"kind": "register"}"#;

#[test]
fn every_built_in_file_parses_with_unique_keys() {
    for (name, text) in FILES {
        assert!(text.len() < 20_480, "{name} is too large");
        Catalogue::parse(&[(name, text)]).unwrap_or_else(|e| panic!("{e}"));
    }
    let all = Catalogue::builtin();
    assert!(!all.entries().is_empty());
    let mut keys: Vec<&str> = all.entries().iter().map(|e| e.key.as_str()).collect();
    keys.sort_unstable();
    let count = keys.len();
    keys.dedup();
    assert_eq!(keys.len(), count, "a key is listed twice");
}

#[test]
fn every_built_in_address_is_https_without_credentials() {
    for entry in Catalogue::builtin().entries() {
        let Address::Url(url) = &entry.server else {
            panic!("{}: a template", entry.key);
        };
        assert!(url.starts_with("https://"), "{}: {url}", entry.key);
        let parsed = Url::parse(url).unwrap();
        assert!(plain(&parsed), "{}: {url}", entry.key);
        assert_eq!(entry.transport, Transport::Http);
        // Each built-in entry is found for its own key and address.
        let found = Catalogue::builtin()
            .lookup(Some(&entry.key), &remote(url))
            .cloned();
        assert_eq!(found.as_ref(), Some(entry));
    }
}

#[test]
fn a_key_listed_twice_is_refused() {
    let a = entry("notes", "https://notes.example/mcp", REGISTER);
    let b = entry("notes", "https://other.example/mcp", REGISTER);
    let error = one(&format!("{a}, {b}")).unwrap_err();
    assert!(error.contains("twice"), "{error}");
}

#[test]
fn an_address_must_be_https_and_carry_nothing_else() {
    for url in [
        "http://notes.example/mcp",
        "https://me:pw@notes.example/mcp",
        "https://me@notes.example/mcp",
        "https://notes.example/mcp?key=1",
        "https://notes.example/mcp#top",
        "notes.example/mcp",
    ] {
        assert!(one(&entry("notes", url, REGISTER)).is_err(), "{url}");
    }
    assert!(one(&entry("notes", "https://notes.example/mcp", REGISTER)).is_ok());
}

#[test]
fn entries_are_checked_whole() {
    let cases = [
        entry("Notes", "https://notes.example/mcp", REGISTER),
        entry(
            "notes",
            "https://notes.example/mcp",
            r#"{"kind": "mystery"}"#,
        ),
        entry(
            "notes",
            "https://notes.example/mcp",
            r#"{"kind": "token", "header": "bad header", "how_to_get": "Settings."}"#,
        ),
        entry(
            "notes",
            "https://notes.example/mcp",
            r#"{"kind": "token", "header": "x-api-key", "how_to_get": " "}"#,
        ),
        entry("notes", "https://notes.example/mcp", REGISTER).replace("\"vendor\"", "\"maker\""),
        entry("notes", "https://notes.example/mcp", REGISTER)
            .replace("\"http\"", "\"carrier pigeon\""),
    ];
    for case in cases {
        assert!(one(&case).is_err(), "{case}");
    }
    let other = r#"{"version": 2, "entries": []}"#;
    assert!(Catalogue::parse(&[("v2.json", other)]).is_err());
}

#[test]
fn a_template_is_checked_and_never_matched() {
    let with = |template: &str| {
        entry("notes", "x", REGISTER).replace(
            r#"{"url": "x"}"#,
            &format!(r#"{{"template": "{template}"}}"#),
        )
    };
    let ok = one(&with("https://{account}.notes.example/mcp")).unwrap();
    assert!(ok
        .lookup(Some("notes"), &remote("https://acme.notes.example/mcp"))
        .is_none());
    for bad in [
        "https://notes.example/mcp",
        "http://{account}.notes.example/mcp",
        "https://{Account}.notes.example/mcp",
        "https://{account.notes.example/mcp",
        "https://notes.example/}mcp/{a}",
    ] {
        assert!(one(&with(bad)).is_err(), "{bad}");
    }
}

#[test]
fn lookup_needs_the_key_and_the_same_address() {
    let list = one(&entry("notes", "https://notes.example/mcp", REGISTER)).unwrap();
    let found = |key: Option<&str>, url: &str| list.lookup(key, &remote(url)).is_some();
    assert!(found(Some("notes"), "https://notes.example/mcp"));
    assert!(found(Some("notes"), "https://notes.example/mcp/"));
    assert!(found(Some("notes"), "https://NOTES.example/mcp"));
    assert!(found(Some("notes"), "https://notes.example:443/mcp"));
    for (key, url) in [
        (None, "https://notes.example/mcp"),
        (Some("other"), "https://notes.example/mcp"),
        (Some("notes"), "https://evil.example/mcp"),
        (Some("notes"), "https://notes.example.evil.example/mcp"),
        (Some("notes"), "https://notes.example:8443/mcp"),
        (Some("notes"), "http://notes.example/mcp"),
        (Some("notes"), "https://notes.example/mcp/more"),
        (Some("notes"), "https://notes.example/"),
        (Some("notes"), "https://notes.example/MCP"),
        (Some("notes"), "https://me@notes.example/mcp"),
        (Some("notes"), "https://notes.example/mcp?x=1"),
        (Some("notes"), "not an address"),
    ] {
        assert!(!found(key, url), "{key:?} {url}");
    }
    let local = Server::Local {
        command: "notes".into(),
        args: Vec::new(),
    };
    assert!(list.lookup(Some("notes"), &local).is_none());
}

#[test]
fn rebasing_moves_entries_to_loopback_only() {
    let list = one(&entry("notes", "https://notes.example/mcp", REGISTER)).unwrap();
    let moved = list.rebased("http://127.0.0.1:4100").unwrap();
    let at = |url: &str| moved.lookup(Some("notes"), &remote(url)).is_some();
    assert!(at("http://127.0.0.1:4100/mcp"));
    assert!(!at("https://notes.example/mcp"));
    assert!(!at("http://127.0.0.1:4101/mcp"));
    assert!(!at("http://localhost:4100/mcp"));
    for origin in [
        "https://notes.example",
        "http://10.0.0.1:4100",
        "http://127.0.0.1",
        "http://127.0.0.1:4100/base",
        "http://me@127.0.0.1:4100",
    ] {
        assert!(list.rebased(origin).is_err(), "{origin}");
    }
}

fn tool(name: &str, read_only: bool) -> ToolInfo {
    ToolInfo {
        name: name.into(),
        description: String::new(),
        read_only,
        input_schema: serde_json::json!({}),
    }
}

#[test]
fn an_entry_marks_tools_as_acting_and_never_the_reverse() {
    let text = entry("notes", "https://notes.example/mcp", REGISTER)
        .replace("\"auth\"", r#""acts": ["search", "delete"], "auth""#);
    let list = one(&text).unwrap();
    let mut tools = [
        tool("search", true),
        tool("delete", false),
        tool("find", true),
    ];
    list.get("notes").unwrap().mark(&mut tools);
    let marks: Vec<_> = tools
        .iter()
        .map(|t| (t.name.as_str(), t.read_only))
        .collect();
    assert_eq!(
        marks,
        [("search", false), ("delete", false), ("find", true)]
    );
}

#[test]
fn only_a_register_entry_is_signed_in_to_in_the_browser() {
    let token =
        r#"{"kind": "token", "header": "x-api-key", "how_to_get": "Make one under Settings."}"#;
    let cases = [
        (REGISTER, None),
        (token, Some("Settings")),
        (r#"{"kind": "open"}"#, Some("no sign-in")),
    ];
    for (auth, refusal) in cases {
        let list = one(&entry("notes", "https://notes.example/mcp", auth)).unwrap();
        let said = list.get("notes").unwrap().may_sign_in();
        match refusal {
            None => assert!(said.is_ok()),
            Some(words) => assert!(said.unwrap_err().contains(words)),
        }
    }
}
