// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `cargo xtask catalog-check`: the connector catalog's markdown row files
//! and its JSON files hold the same rows. Compared per key: the server
//! address, transport, auth, registration, build approach and batch.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

/// Markdown row files, each with the JSON file its rows belong in and the
/// build approaches its rows may have.
pub const FILES: [(&str, &str, &[&str]); 3] = [
    ("catalog-proxy.md", "catalog.json", &["proxy"]),
    ("catalog-own.md", "catalog.json", &["own", "own+proxy"]),
    ("catalog-partners.md", "catalog-partners.json", &["partner"]),
];

const URL_STATUS: [&str; 6] = [
    "public",
    "tenant",
    "host-only",
    "none",
    "unverified",
    "vendor-hosted",
];

/// One row reduced to the fields both forms carry.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    file: String,
    url: Option<String>,
    url_status: String,
    transport: String,
    auth: String,
    registration: bool,
    approach: String,
    batch: String,
}

/// Reads the catalog under `docs/mcp` of `root` and compares it.
pub fn check(root: &Path) -> Result<usize, String> {
    let dir = root.join("docs/mcp");
    let read =
        |name: &str| std::fs::read_to_string(dir.join(name)).map_err(|e| format!("{name}: {e}"));
    let mut markdown = Vec::new();
    let mut json = BTreeMap::new();
    for (md, js, _) in FILES {
        markdown.push((md.to_string(), js.to_string(), read(md)?));
        if !json.contains_key(js) {
            json.insert(js.to_string(), read(js)?);
        }
    }
    let json: Vec<(String, String)> = json.into_iter().collect();
    compare(&markdown, &json)
}

/// `markdown` is (file, JSON file it belongs in, text); `json` is (file,
/// text). Returns the number of rows, or every disagreement found.
pub fn compare(
    markdown: &[(String, String, String)],
    json: &[(String, String)],
) -> Result<usize, String> {
    let mut errors = Vec::new();
    let mut from_md = BTreeMap::new();
    for (name, target, text) in markdown {
        for (key, row) in markdown_rows(name, target, text, &mut errors) {
            if from_md.insert(key.clone(), row).is_some() {
                errors.push(format!("{key}: listed twice in the markdown"));
            }
        }
    }
    let mut from_json = BTreeMap::new();
    for (name, text) in json {
        for (key, row) in json_rows(name, text, &mut errors) {
            if from_json.insert(key.clone(), row).is_some() {
                errors.push(format!("{key}: listed twice in the JSON"));
            }
        }
    }
    for (key, md) in &from_md {
        match from_json.get(key) {
            None => errors.push(format!(
                "{key}: in the markdown for {}, missing there",
                md.file
            )),
            Some(js) if js != md => {
                errors.push(format!("{key}: markdown {md:?} but JSON {js:?}"));
            }
            Some(_) => {}
        }
    }
    for (key, js) in &from_json {
        if !from_md.contains_key(key) {
            errors.push(format!("{key}: in {} but in no markdown file", js.file));
        }
    }
    if errors.is_empty() {
        Ok(from_md.len())
    } else {
        Err(errors.join("\n"))
    }
}

fn cells(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    inner.split('|').map(|c| c.trim().to_string()).collect()
}

fn markdown_rows(
    name: &str,
    target: &str,
    text: &str,
    errors: &mut Vec<String>,
) -> Vec<(String, Row)> {
    let mut lines = text.lines().filter(|l| l.trim_start().starts_with('|'));
    let Some(header) = lines.next() else {
        errors.push(format!("{name}: no table"));
        return Vec::new();
    };
    let header = cells(header);
    let column = |title: &str| header.iter().position(|h| h == title);
    let wanted = ["Key", "Server", "Tr.", "Auth", "Reg.", "Build", "Batch"];
    let Some(at): Option<Vec<usize>> = wanted.iter().map(|t| column(t)).collect() else {
        errors.push(format!("{name}: the table lacks one of {wanted:?}"));
        return Vec::new();
    };
    let mut rows = Vec::new();
    for line in lines.filter(|l| !l.contains("---")) {
        let c = cells(line);
        if c.len() != header.len() {
            errors.push(format!(
                "{name}: {} cells, not {}: {line}",
                c.len(),
                header.len()
            ));
            continue;
        }
        let server = &c[at[1]];
        let (url, url_status) = match server.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
            Some(address) => {
                let status = if address.contains('{') {
                    "tenant"
                } else {
                    "public"
                };
                (Some(format!("https://{address}")), status.to_string())
            }
            None => (None, server.clone()),
        };
        let registration = match c[at[4]].as_str() {
            "y" => true,
            "n" => false,
            other => {
                errors.push(format!(
                    "{name}: {}: Reg. is {other:?}, not y or n",
                    c[at[0]]
                ));
                false
            }
        };
        let allowed = FILES.iter().find(|f| f.0 == name).map(|f| f.2);
        if allowed.is_some_and(|a| !a.contains(&c[at[5]].as_str())) {
            errors.push(format!(
                "{name}: {}: build {} does not belong here",
                c[at[0]], c[at[5]]
            ));
        }
        let row = Row {
            file: target.to_string(),
            url,
            url_status,
            transport: c[at[2]].clone(),
            auth: c[at[3]].clone(),
            registration,
            approach: c[at[5]].clone(),
            batch: c[at[6]].clone(),
        };
        rows.push((c[at[0]].clone(), row));
    }
    rows
}

fn json_rows(name: &str, text: &str, errors: &mut Vec<String>) -> Vec<(String, Row)> {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(e) => {
            errors.push(format!("{name}: {e}"));
            return Vec::new();
        }
    };
    let columns: Vec<&str> = value["columns"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let wanted = [
        "key",
        "url",
        "url_status",
        "transport",
        "auth",
        "registration",
        "approach",
        "batch",
    ];
    let Some(at): Option<Vec<usize>> = wanted
        .iter()
        .map(|w| columns.iter().position(|c| c == w))
        .collect()
    else {
        errors.push(format!("{name}: columns lack one of {wanted:?}"));
        return Vec::new();
    };
    let Some(list) = value["rows"].as_array() else {
        errors.push(format!("{name}: no rows array"));
        return Vec::new();
    };
    let mut rows = Vec::new();
    for raw in list {
        let text = |i: usize| raw[at[i]].as_str().unwrap_or_default().to_string();
        let key = text(0);
        if raw.as_array().map(Vec::len) != Some(columns.len()) {
            errors.push(format!("{name}: {key}: not {} fields", columns.len()));
            continue;
        }
        let strings = [0, 2, 3, 4, 6, 7].iter().all(|&i| raw[at[i]].is_string());
        if !strings || !raw[at[5]].is_boolean() {
            errors.push(format!("{name}: {key}: a field has the wrong type"));
            continue;
        }
        let url = match &raw[at[1]] {
            Value::Null => None,
            Value::String(url)
                if url.len() > "https://".len()
                    && url.starts_with("https://")
                    && !url.contains(char::is_whitespace) =>
            {
                Some(url.clone())
            }
            other => {
                errors.push(format!(
                    "{name}: {key}: url {other} is neither null nor https://"
                ));
                None
            }
        };
        let url_status = text(2);
        if !URL_STATUS.contains(&url_status.as_str()) {
            errors.push(format!("{name}: {key}: unknown url_status {url_status:?}"));
        }
        let fixed = matches!(url_status.as_str(), "public" | "tenant");
        if fixed != url.is_some() {
            errors.push(format!(
                "{name}: {key}: url_status {url_status:?} with url {url:?}"
            ));
        }
        let row = Row {
            file: name.to_string(),
            url,
            url_status,
            transport: text(3),
            auth: text(4),
            registration: raw[at[5]] == Value::Bool(true),
            approach: text(6),
            batch: text(7),
        };
        rows.push((key, row));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str =
        "| Key | Server | Tr. | Auth | Reg. | Build | Batch |\n|---|---|---|---|---|---|---|\n\
        | one | `a.example/mcp` | http | dcr | n | proxy | C1 |\n\
        | two | none | - | key | n | own | C9 |\n";

    fn json(transport: &str) -> String {
        format!(
            r#"{{"columns": ["key", "url", "url_status", "transport", "auth", "registration", "approach", "batch"],
            "rows": [["one", "https://a.example/mcp", "public", "{transport}", "dcr", false, "proxy", "C1"],
                     ["two", null, "none", "-", "key", false, "own", "C9"]]}}"#
        )
    }

    fn run(json_text: String) -> Result<usize, String> {
        let md = [("t.md".to_string(), "t.json".to_string(), MD.to_string())];
        compare(&md, &[("t.json".to_string(), json_text)])
    }

    #[test]
    fn agreeing_files_pass() {
        assert_eq!(run(json("http")), Ok(2));
    }

    #[test]
    fn a_differing_field_is_reported() {
        let error = run(json("sse")).unwrap_err();
        assert!(error.starts_with("one:"), "{error}");
    }

    #[test]
    fn a_missing_row_is_reported() {
        let text = json("http").replace(
            r#"["two", null, "none", "-", "key", false, "own", "C9"]"#,
            "",
        );
        let text = text.replace("],\n", "]\n");
        let error = run(text).unwrap_err();
        assert!(
            error.contains("two: in the markdown for t.json, missing there"),
            "{error}"
        );
    }

    #[test]
    fn a_wrong_type_is_reported() {
        let error = run(json("http").replace("dcr\", false", "dcr\", \"false\"")).unwrap_err();
        assert!(error.contains("one: a field has the wrong type"), "{error}");
    }

    #[test]
    fn a_row_in_the_wrong_file_is_reported() {
        let md = [(
            "catalog-own.md".to_string(),
            "t.json".to_string(),
            MD.to_string(),
        )];
        let error = compare(&md, &[("t.json".to_string(), json("http"))]).unwrap_err();
        assert!(
            error.contains("one: build proxy does not belong here"),
            "{error}"
        );
    }

    #[test]
    fn the_repo_catalog_agrees() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert_eq!(check(root), Ok(112));
    }
}
