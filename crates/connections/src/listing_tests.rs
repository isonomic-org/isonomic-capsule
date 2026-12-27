// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which entries are listed as available and which as coming soon.

use super::*;
use crate::clients::Clients;

/// Three registered clients: one that signs in on loopback with no secret,
/// one whose secret only a server could keep, one through a relay.
const CLIENTS: &str = r#"{"version": 1, "clients": [
    {"name": "notes-desktop", "vendor": "Notes Inc", "client_id": "id-1.apps.notes.example",
     "issuer": "https://login.notes.example/oauth", "redirect": "loopback-any-port"},
    {"name": "mail-server", "vendor": "Mail Inc", "client_id": "id-2.apps.mail.example",
     "issuer": "https://login.mail.example/oauth", "redirect": "loopback-any-port",
     "secret": "confidential"},
    {"name": "chat-relay", "vendor": "Chat Inc", "client_id": "id-3.apps.chat.example",
     "issuer": "https://login.chat.example/oauth", "redirect": "https-relay"}]}"#;

fn entry(key: &str, name: &str, auth: &str) -> String {
    format!(
        r#"{{"key": "{key}", "name": "{name}", "vendor": "Someone", "server": {{"url": "https://{key}.example/mcp"}},
            "transport": "http", "auth": {auth}}}"#
    )
}

fn catalogue() -> Catalogue {
    let entries = [
        entry(
            "notes",
            "Notes",
            r#"{"kind": "registered", "client": "notes-desktop"}"#,
        ),
        entry(
            "mail",
            "Mail",
            r#"{"kind": "registered", "client": "mail-server"}"#,
        ),
        entry(
            "chat",
            "Chat",
            r#"{"kind": "registered", "client": "chat-relay"}"#,
        ),
        entry("docs", "Docs", r#"{"kind": "register"}"#),
        entry(
            "files",
            "Files",
            r#"{"kind": "app_needed", "register_at": "https://developers.files.example/apps"}"#,
        ),
        entry(
            "data",
            "Data",
            r#"{"kind": "token", "header": "x-api-key", "how_to_get": "Settings, then Keys."}"#,
        ),
    ];
    let text = format!(r#"{{"version": 1, "entries": [{}]}}"#, entries.join(","));
    let clients = Clients::parse(CLIENTS, &|_| None).unwrap();
    Catalogue::parse_with(&[("test.json", &text)], clients).unwrap()
}

#[test]
fn every_entry_is_listed_in_order_and_says_whether_it_can_be_added() {
    let listed = catalogue().listing();
    let keys: Vec<_> = listed.iter().map(|l| l.entry.key.as_str()).collect();
    assert_eq!(keys, ["notes", "mail", "chat", "docs", "files", "data"]);
    let available = |key: &str| {
        listed
            .iter()
            .find(|l| l.entry.key == key)
            .map(|l| l.availability.clone())
            .unwrap()
    };
    for key in ["notes", "docs", "data"] {
        assert_eq!(available(key), Availability::Available, "{key}");
    }
    for (key, name) in [("mail", "Mail"), ("chat", "Chat")] {
        let Availability::ComingSoon { reason } = available(key) else {
            panic!("{key} should be coming soon");
        };
        // The same words a sign-in to it is refused with.
        assert!(reason.starts_with(name), "{reason}");
        assert!(reason.contains("cannot do yet"), "{reason}");
    }
    let Availability::ComingSoon { reason } = available("files") else {
        panic!("files should be coming soon");
    };
    let files = catalogue();
    let refused = files.get("files").unwrap().may_sign_in().unwrap_err();
    assert_eq!(reason, refused, "the same words a sign-in is refused with");
    assert!(
        reason.contains("needs an app registered with Someone"),
        "{reason}"
    );
}

#[test]
fn every_built_in_entry_is_listed() {
    let built = Catalogue::builtin();
    let listed = built.listing();
    assert_eq!(listed.len(), built.entries().len());
    // The files that give an order come first, by it: the curated groups
    // ahead of the directory ones.
    assert_eq!(listed[0].entry.key, "notion");
}

#[test]
fn an_entry_from_a_file_not_checked_yet_is_coming_soon() {
    let text = format!(
        r#"{{"version": 1, "checked": false, "entries": [{}]}}"#,
        entry("docs", "Docs", r#"{"kind": "register"}"#)
    );
    let list = Catalogue::parse(&[("unchecked.json", &text)]).unwrap();
    let docs = list.get("docs").unwrap();
    let Availability::ComingSoon { reason } = list.availability(docs) else {
        panic!("docs should be coming soon");
    };
    assert!(
        reason.contains("not checked with its server yet"),
        "{reason}"
    );
    assert_eq!(docs.may_sign_in().unwrap_err(), reason);
    // A file that says nothing is checked.
    let list = catalogue();
    assert!(!list.get("docs").unwrap().unchecked);
}

#[test]
fn only_the_directory_files_are_not_checked_yet() {
    let built = Catalogue::builtin();
    for key in ["notion", "github", "datadog", "morningstar"] {
        assert!(!built.get(key).unwrap().unchecked, "{key}");
    }
    assert!(built.entries().iter().any(|e| e.unchecked));
}
