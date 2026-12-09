// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Account address templates: how they are checked, and which filled
//! addresses they take.

use super::*;

fn template(variants: &[&str], parts: &str) -> Template {
    let variants: Vec<String> = variants.iter().map(|v| format!("{v:?}")).collect();
    let text = format!(
        r#"{{"variants": [{}], "parts": [{parts}]}}"#,
        variants.join(",")
    );
    serde_json::from_str(&text).unwrap()
}

const ACCOUNT: &str = r#"{"name": "account", "kind": "host_label", "pattern": "[a-z0-9-]{1,63}"}"#;
const DB: &str =
    r#"{"name": "database", "kind": "path_segment", "pattern": "[A-Za-z0-9_.-]{1,255}"}"#;

fn warehouse() -> Template {
    template(
        &["https://{account}.warehouse.example/api/databases/{database}/mcp"],
        &format!("{ACCOUNT}, {DB}"),
    )
}

fn takes(t: &Template, raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|given| t.matches(raw, &given))
}

#[test]
fn good_parts_are_taken() {
    let t = warehouse();
    t.check().unwrap();
    for good in [
        "https://acme.warehouse.example/api/databases/SALES/mcp",
        "https://acme-eu-1.warehouse.example/api/databases/sales_2026.v1/mcp",
        "https://ACME.warehouse.example/api/databases/x/mcp/",
        "https://acme.warehouse.example:443/api/databases/x/mcp",
    ] {
        assert!(takes(&t, good), "{good}");
    }
}

#[test]
fn parts_with_slashes_credentials_dots_escapes_or_ports_are_refused() {
    let t = warehouse();
    for bad in [
        // A part with `/`: another path, or another host.
        "https://acme.warehouse.example/api/databases/a/b/mcp",
        "https://evil.example/x.warehouse.example/api/databases/a/mcp",
        // `@`: credentials, or a host hidden behind them.
        "https://evil.example@acme.warehouse.example/api/databases/a/mcp",
        "https://acme.warehouse.example/api/databases/a@b/mcp",
        // `..`, in a part or as one.
        "https://acme.warehouse.example/api/databases/../mcp",
        "https://acme.warehouse.example/api/databases/a..b/mcp",
        "https://acme.warehouse.example/api/x/../databases/a/mcp",
        // Escapes.
        "https://acme.warehouse.example/api/databases/a%2Fb/mcp",
        "https://ac%6De.warehouse.example/api/databases/a/mcp",
        // Ports.
        "https://acme.warehouse.example:8443/api/databases/a/mcp",
        "https://acme:1.warehouse.example/api/databases/a/mcp",
        // Empty parts.
        "https://.warehouse.example/api/databases/a/mcp",
        "https://acme.warehouse.example/api/databases//mcp",
        "https://acme.warehouse.example/api/databases/mcp",
        // A part that is more than one label, or not a label.
        "https://a.b.warehouse.example/api/databases/x/mcp",
        "https://-acme.warehouse.example/api/databases/x/mcp",
        "https://acme_1.warehouse.example/api/databases/x/mcp",
        // Anything else changed or added.
        "http://acme.warehouse.example/api/databases/x/mcp",
        "https://acme.warehouse.example.evil.example/api/databases/x/mcp",
        "https://acme.warehouse.example/api/databases/x/mcp/more",
        "https://acme.warehouse.example/api/databases/x/MCP",
        "https://acme.warehouse.example/api/databases/x/mcp?x=1",
        "https://acme.warehouse.example/api/databases/x/mcp#x",
    ] {
        assert!(!takes(&t, bad), "{bad}");
    }
}

#[test]
fn a_part_is_held_to_its_pattern() {
    let t = template(
        &["https://{account}.warehouse.example/mcp"],
        r#"{"name": "account", "kind": "host_label", "pattern": "[a-z]{2,4}"}"#,
    );
    t.check().unwrap();
    assert!(takes(&t, "https://abcd.warehouse.example/mcp"));
    for bad in ["a", "abcde", "ab1", "ab-c"] {
        let raw = format!("https://{bad}.warehouse.example/mcp");
        assert!(!takes(&t, &raw), "{raw}");
    }
}

#[test]
fn each_fixed_suffix_is_a_variant_and_none_is_a_free_host() {
    let t = template(
        &[
            "https://{workspace}.cloud.notebooks.example/api/mcp",
            "https://{workspace}.notebooks-eu.example/api/mcp",
        ],
        r#"{"name": "workspace", "kind": "host_label", "pattern": "[a-z0-9-]{1,63}"}"#,
    );
    t.check().unwrap();
    assert!(takes(&t, "https://w1.cloud.notebooks.example/api/mcp"));
    assert!(takes(&t, "https://w1.notebooks-eu.example/api/mcp"));
    assert!(!takes(&t, "https://w1.notebooks.example/api/mcp"));
    assert!(!takes(&t, "https://w1.evil.example/api/mcp"));

    // A part that would be the whole host, or its suffix, is refused.
    for host in [
        "{workspace}",
        "{workspace}.example",
        "x.{workspace}.example",
    ] {
        let t = template(
            &[&format!("https://{host}/mcp")],
            r#"{"name": "workspace", "kind": "host_label", "pattern": "[a-z0-9-]{1,63}"}"#,
        );
        assert!(t.check().is_err(), "{host}");
    }
}

#[test]
fn a_template_is_checked_whole() {
    let label = |pattern: &str| {
        format!(r#"{{"name": "account", "kind": "host_label", "pattern": "{pattern}"}}"#)
    };
    let segment = |pattern: &str| {
        format!(r#"{{"name": "account", "kind": "path_segment", "pattern": "{pattern}"}}"#)
    };
    let good = "https://{account}.warehouse.example/mcp";
    let cases: Vec<(Vec<&str>, String)> = vec![
        (vec![], label("[a-z]{1,9}")),
        (
            vec!["http://{account}.warehouse.example/mcp"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://{account}.warehouse.example:8443/mcp"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://me@{account}.warehouse.example/mcp"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://x{account}.warehouse.example/mcp"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://{account.warehouse.example/mcp"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://{other}.warehouse.example/mcp"],
            label("[a-z]{1,9}"),
        ),
        (vec!["https://warehouse.example/mcp/x"], label("[a-z]{1,9}")),
        (
            vec!["https://{account}.{account}.warehouse.example/mcp"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://{account}.warehouse.example/../mcp"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://{account}.warehouse.example/a%2F/mcp"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://{account}.warehouse.example/mcp?x=1"],
            label("[a-z]{1,9}"),
        ),
        (
            vec!["https://warehouse.example.test/{account}"],
            label("[a-z]{1,9}"),
        ),
        (vec![good], segment("[a-z]{1,9}")),
        (vec![good], label("[a-z/]{1,9}")),
        (vec![good], label("[a-z.]{1,9}")),
        (vec![good], label("[a-z@]{1,9}")),
        (vec![good], label("[a-z%]{1,9}")),
        (vec![good], label("[a-z:]{1,9}")),
        (vec![good], label("[A-Z]{1,9}")),
        (vec![good], label("[a-z]{0,9}")),
        (vec![good], label("[a-z]{1,64}")),
        (vec![good], label("[a-z]{3,2}")),
        (vec![good], label("[z-a]{1,9}")),
        (vec![good], label("[]{1,9}")),
        (vec![good], label("a-z{1,9}")),
        (vec![good], label("[a-z]+")),
    ];
    for (variants, part) in cases {
        let t = template(&variants, &part);
        assert!(t.check().is_err(), "{variants:?} {part}");
    }
    let named = |name: &str| {
        let part =
            format!(r#"{{"name": "{name}", "kind": "host_label", "pattern": "[a-z]{{1,9}}"}}"#);
        template(
            &[&format!("https://{{{name}}}.warehouse.example/mcp")],
            &part,
        )
    };
    assert!(named("account").check().is_ok());
    assert!(named("Account").check().is_err());
    assert!(named("").check().is_err());
    let twice = template(
        &[good],
        &format!("{}, {}", label("[a-z]{1,9}"), label("[a-z]{1,9}")),
    );
    assert!(twice.check().is_err());
    let unused = template(&[good], &format!("{}, {DB}", label("[a-z]{1,9}")));
    assert!(unused.check().is_err(), "every part in every variant");
}
