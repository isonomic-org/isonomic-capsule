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

const APP_NEEDED: &str =
    r#"{"kind": "app_needed", "register_at": "https://developers.notes.example/apps"}"#;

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
fn every_data_file_is_built_in() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("catalogue");
    let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".json"))
        .collect();
    on_disk.sort_unstable();
    let mut built_in: Vec<String> = FILES.iter().map(|(n, _)| n.to_string()).collect();
    built_in.sort_unstable();
    assert_eq!(on_disk, built_in, "a data file is not compiled in");
    for (name, text) in FILES {
        let same = std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(same, text, "{name}");
    }
}

#[test]
fn the_files_that_give_an_order_come_first() {
    let named: Vec<&str> = FILES.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        named[..4],
        [
            "work-and-docs.json",
            "developer-and-data.json",
            "analytics-meetings-and-money.json",
            "finance-and-science.json"
        ]
    );
    let mut rest = named[4..].to_vec();
    rest.sort_unstable();
    assert_eq!(rest, named[4..], "the rest come by name");
}

#[test]
fn every_built_in_address_is_https_without_credentials() {
    for entry in Catalogue::builtin().entries() {
        // One address, or each regional one; no built-in entry is a
        // template yet.
        let urls: Vec<&String> = match &entry.server {
            Address::Url(url) => vec![url],
            Address::Regions(regions) => regions.iter().map(|r| &r.url).collect(),
            Address::Template(_) => panic!("{}: a template", entry.key),
        };
        for url in urls {
            assert!(url.starts_with("https://"), "{}: {url}", entry.key);
            let parsed = Url::parse(url).unwrap();
            assert!(plain(&parsed), "{}: {url}", entry.key);
            // Each built-in entry is found for its own key at each of its
            // addresses.
            let found = Catalogue::builtin()
                .lookup(Some(&entry.key), &remote(url))
                .cloned();
            assert_eq!(found.as_ref(), Some(entry), "{}: {url}", entry.key);
        }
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

fn with_server(server: &str) -> String {
    entry("notes", "x", REGISTER).replace(r#"{"url": "x"}"#, server)
}

#[test]
fn a_template_entry_is_found_for_a_filled_address_only() {
    let server = r#"{"template": {"variants": ["https://{account}.notes.example/mcp"],
        "parts": [{"name": "account", "kind": "host_label", "pattern": "[a-z0-9-]{1,63}"}]}}"#;
    let list = one(&with_server(server)).unwrap();
    let found = |url: &str| list.lookup(Some("notes"), &remote(url)).is_some();
    assert!(found("https://acme.notes.example/mcp"));
    for bad in [
        "https://notes.example/mcp",
        "https://a.b.notes.example/mcp",
        "https://acme.notes.example:8443/mcp",
        "https://x@acme.notes.example/mcp",
        "https://acme.notes.example/mcp/../mcp",
    ] {
        assert!(!found(bad), "{bad}");
    }
    // Moved to loopback, a template stays where it is.
    let moved = list.rebased("http://127.0.0.1:4100").unwrap();
    assert_eq!(moved.get("notes"), list.get("notes"));
    // A template that is not well formed is refused with the file.
    let plain = r#"{"template": {"variants": ["https://notes.example/mcp"], "parts": []}}"#;
    assert!(one(&with_server(plain)).is_err());
    assert!(one(&with_server(
        r#"{"template": "https://{a}.notes.example/mcp"}"#
    ))
    .is_err());
}

#[test]
fn any_regional_address_is_the_entrys_own() {
    let server = r#"{"regions": [{"name": "US", "url": "https://mcp.notes.example/mcp"},
                                 {"name": "EU", "url": "https://mcp.eu.notes.example/mcp"}]}"#;
    let list = one(&with_server(server)).unwrap();
    let found = |url: &str| list.lookup(Some("notes"), &remote(url)).is_some();
    assert!(found("https://mcp.notes.example/mcp"));
    assert!(found("https://mcp.eu.notes.example/mcp/"));
    for bad in [
        "https://mcp.us.notes.example/mcp",
        "https://mcp.eu.notes.example/mcp/more",
        "https://mcp.eu.notes.example:8443/mcp",
        "https://mcp.notes.example/eu/mcp",
        "http://mcp.eu.notes.example/mcp",
    ] {
        assert!(!found(bad), "{bad}");
    }
    let moved = list.rebased("http://127.0.0.1:4100").unwrap();
    assert!(moved
        .lookup(Some("notes"), &remote("http://127.0.0.1:4100/mcp"))
        .is_some());
    assert!(moved
        .lookup(Some("notes"), &remote("https://mcp.eu.notes.example/mcp"))
        .is_none());

    let region = |name: &str, url: &str| format!(r#"{{"name": "{name}", "url": "{url}"}}"#);
    let (us, eu) = ("https://a.example/mcp", "https://eu.a.example/mcp");
    for bad in [
        vec![region("US", us)],
        vec![region("US", us), region("US", eu)],
        vec![region("US", us), region("EU", us)],
        vec![region("US", us), region(" ", eu)],
        vec![region("US", us), region("EU", "http://eu.a.example/mcp")],
        vec![
            region("US", us),
            region("EU", "https://eu.a.example/mcp?x=1"),
        ],
    ] {
        let server = format!(r#"{{"regions": [{}]}}"#, bad.join(","));
        assert!(one(&with_server(&server)).is_err(), "{server}");
    }
}

#[test]
fn an_event_stream_entry_says_so() {
    let sse = entry("notes", "https://notes.example/sse", REGISTER)
        .replace(r#""transport": "http""#, r#""transport": "sse""#);
    let list = one(&sse).unwrap();
    assert_eq!(list.get("notes").unwrap().transport, Transport::Sse);
    let other = sse.replace(r#""transport": "sse""#, r#""transport": "websocket""#);
    assert!(one(&other).is_err());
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
        (APP_NEEDED, Some("needs an app registered with Notes Inc")),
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

const CLIENTS: &str = r#"{"version": 1, "clients": [{"name": "notes-desktop",
    "vendor": "Notes Inc", "client_id": "id-1.apps.notes.example",
    "issuer": "https://login.notes.example/oauth", "redirect": "loopback-any-port"}]}"#;

fn with_clients(entry: &str) -> Result<Catalogue, String> {
    let text = format!(r#"{{"version": 1, "entries": [{entry}]}}"#);
    let clients = Clients::parse(CLIENTS, &|_| None).unwrap();
    Catalogue::parse_with(&[("test.json", &text)], clients)
}

#[test]
fn a_registered_entry_names_a_known_client() {
    let auth = r#"{"kind": "registered", "client": "notes-desktop"}"#;
    let list = with_clients(&entry("notes", "https://notes.example/mcp", auth)).unwrap();
    let notes = list.get("notes").unwrap();
    assert!(notes.may_sign_in().is_ok());
    let client = list.client_of(notes).unwrap();
    assert_eq!(client.client_id, "id-1.apps.notes.example");

    let unknown = r#"{"kind": "registered", "client": "somebody-else"}"#;
    let error = with_clients(&entry("notes", "https://notes.example/mcp", unknown)).unwrap_err();
    assert!(error.contains("no such registered client"), "{error}");
    // The built-in clients do not have it either.
    assert!(one(&entry("notes", "https://notes.example/mcp", auth)).is_err());
}

#[test]
fn an_entry_that_needs_an_app_says_where_one_is_registered() {
    let list = one(&entry("notes", "https://notes.example/mcp", APP_NEEDED)).unwrap();
    let Auth::AppNeeded { register_at } = &list.get("notes").unwrap().auth else {
        panic!("not an app_needed entry");
    };
    assert_eq!(register_at, "https://developers.notes.example/apps");
    for page in [
        "http://developers.notes.example/apps",
        "https://u:p@developers.notes.example/apps",
        "apps",
    ] {
        let auth = format!(r#"{{"kind": "app_needed", "register_at": "{page}"}}"#);
        assert!(
            one(&entry("notes", "https://notes.example/mcp", &auth)).is_err(),
            "{page}"
        );
    }
    let without = r#"{"kind": "app_needed"}"#;
    assert!(one(&entry("notes", "https://notes.example/mcp", without)).is_err());
}

#[test]
fn a_metadata_document_entry_gives_an_https_address() {
    let good = r#"{"kind": "metadata_document", "url": "https://app.example/client.json"}"#;
    let list = one(&entry("notes", "https://notes.example/mcp", good)).unwrap();
    assert!(list.get("notes").unwrap().may_sign_in().is_ok());
    for url in [
        "http://app.example/client.json",
        "https://app.example/client.json?x=1",
        "client.json",
    ] {
        let auth = format!(r#"{{"kind": "metadata_document", "url": "{url}"}}"#);
        assert!(
            one(&entry("notes", "https://notes.example/mcp", &auth)).is_err(),
            "{url}"
        );
    }
}

#[test]
fn rebasing_moves_a_registered_clients_issuer_too() {
    let auth = r#"{"kind": "registered", "client": "notes-desktop"}"#;
    let list = with_clients(&entry("notes", "https://notes.example/mcp", auth)).unwrap();
    let moved = list.rebased("http://127.0.0.1:4100").unwrap();
    let client = moved.clients().get("notes-desktop").unwrap();
    assert_eq!(client.issuer, "http://127.0.0.1:4100/oauth");
}

#[test]
fn an_entrys_scopes_come_before_its_clients() {
    let mut endpoints = oauth::Endpoints {
        issuer: "https://login.notes.example".into(),
        authorization: "https://login.notes.example/authorize".into(),
        token: "https://login.notes.example/token".into(),
        registration: None,
        metadata_documents: false,
        resource: "https://notes.example/mcp".into(),
        scopes: vec!["server".into()],
    };
    let text = r#"{"version": 1, "clients": [{"name": "c", "vendor": "V",
        "client_id": "x", "issuer": "https://login.notes.example",
        "redirect": "loopback-any-port", "scopes": ["client"]}]}"#;
    let clients = Clients::parse(text, &|_| None).unwrap();
    let client = clients.get("c");
    let bare = one(&entry("notes", "https://notes.example/mcp", REGISTER)).unwrap();
    bare.get("notes").unwrap().scope(&mut endpoints, None);
    assert_eq!(endpoints.scopes, ["server"]);
    bare.get("notes").unwrap().scope(&mut endpoints, client);
    assert_eq!(endpoints.scopes, ["client"]);
    let scoped = entry("notes", "https://notes.example/mcp", REGISTER)
        .replace("\"auth\"", r#""scopes": ["entry"], "auth""#);
    let scoped = one(&scoped).unwrap();
    scoped.get("notes").unwrap().scope(&mut endpoints, client);
    assert_eq!(endpoints.scopes, ["entry"]);
}
