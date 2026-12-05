// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `cargo xtask catalog-check`: the connector catalog's markdown row files
//! and its JSON files hold the same rows. Every column is compared per key.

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

/// The text columns both forms carry: (markdown title, JSON column).
const TEXT: [(&str, &str); 10] = [
    ("Name", "name"),
    ("Vendor", "vendor"),
    ("Category", "category"),
    ("On", "on"),
    ("Tr.", "transport"),
    ("Auth", "auth"),
    ("Key tools", "tools"),
    ("Build", "approach"),
    ("Batch", "batch"),
    ("Conf.", "confidence"),
];

/// Where the build approach sits in `TEXT`.
const APPROACH: usize = 7;

/// One row, as both forms carry it.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    file: String,
    url: Option<String>,
    url_status: String,
    registration: bool,
    /// The `TEXT` columns, in order.
    text: Vec<String>,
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
    let titles = ["Key", "Server", "Reg."];
    let fixed: Option<Vec<usize>> = titles.iter().map(|t| column(t)).collect();
    let text: Option<Vec<usize>> = TEXT.iter().map(|(t, _)| column(t)).collect();
    let (Some(at), Some(text_at)) = (fixed, text) else {
        errors.push(format!("{name}: the table lacks one of its columns"));
        return Vec::new();
    };
    // The line after the header is its separator: only dashes, colons and
    // bars. A data row is never skipped for what its text contains.
    let separator = lines.next().filter(|l| {
        l.chars()
            .all(|ch| matches!(ch, '|' | '-' | ':') || ch.is_whitespace())
    });
    if separator.is_none() {
        errors.push(format!("{name}: the table has no separator row"));
        return Vec::new();
    }
    let mut rows = Vec::new();
    for line in lines {
        let c = cells(line);
        if c.len() != header.len() {
            errors.push(format!(
                "{name}: {} cells, not {}: {line}",
                c.len(),
                header.len()
            ));
            continue;
        }
        let key = c[at[0]].clone();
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
        let registration = match c[at[2]].as_str() {
            "y" => true,
            "n" => false,
            other => {
                errors.push(format!("{name}: {key}: Reg. is {other:?}, not y or n"));
                false
            }
        };
        let text: Vec<String> = text_at.iter().map(|&i| c[i].clone()).collect();
        let allowed = FILES.iter().find(|f| f.0 == name).map(|f| f.2);
        if allowed.is_some_and(|a| !a.contains(&text[APPROACH].as_str())) {
            errors.push(format!(
                "{name}: {key}: build {} does not belong here",
                text[APPROACH]
            ));
        }
        let row = Row {
            file: target.to_string(),
            url,
            url_status,
            registration,
            text,
        };
        rows.push((key, row));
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
    let column = |name: &str| columns.iter().position(|c| *c == name);
    let fixed: Option<Vec<usize>> = ["key", "url", "url_status", "registration"]
        .iter()
        .map(|c| column(c))
        .collect();
    let text: Option<Vec<usize>> = TEXT.iter().map(|(_, c)| column(c)).collect();
    let (Some(at), Some(text_at)) = (fixed, text) else {
        errors.push(format!("{name}: columns lack one of the catalog's fields"));
        return Vec::new();
    };
    let Some(list) = value["rows"].as_array() else {
        errors.push(format!("{name}: no rows array"));
        return Vec::new();
    };
    let mut rows = Vec::new();
    for raw in list {
        let key = raw[at[0]].as_str().unwrap_or_default().to_string();
        if raw.as_array().map(Vec::len) != Some(columns.len()) {
            errors.push(format!("{name}: {key}: not {} fields", columns.len()));
            continue;
        }
        let strings = [at[0], at[2]]
            .iter()
            .chain(&text_at)
            .all(|&i| raw[i].is_string());
        if !strings || !raw[at[3]].is_boolean() {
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
        let url_status = raw[at[2]].as_str().unwrap_or_default().to_string();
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
            registration: raw[at[3]] == Value::Bool(true),
            text: text_at
                .iter()
                .map(|&i| raw[i].as_str().unwrap_or_default().to_string())
                .collect(),
        };
        rows.push((key, row));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "\
| Key | Name | Vendor | Category | On | Server | Tr. | Auth | Reg. | Key tools | Build | Batch | Conf. |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| one | One | Vendor A | docs | ab | `a.example/mcp` | http | dcr | n | search; fetch | proxy | C1 | high |
| two | Two | Vendor B | mail | b | none | - | key | n | read --- or send | own | C9 | low |
";

    fn json(transport: &str) -> String {
        format!(
            r#"{{"columns": ["key", "name", "vendor", "category", "on", "url", "url_status", "transport", "auth", "registration", "tools", "approach", "batch", "confidence"],
            "rows": [["one", "One", "Vendor A", "docs", "ab", "https://a.example/mcp", "public", "{transport}", "dcr", false, "search; fetch", "proxy", "C1", "high"],
                     ["two", "Two", "Vendor B", "mail", "b", null, "none", "-", "key", false, "read --- or send", "own", "C9", "low"]]}}"#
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
        let text = json("http");
        let cut = text
            .find(
                r#",
                     ["two""#,
            )
            .unwrap();
        let text = format!("{}]}}}}", &text[..cut]);
        let error = run(text).unwrap_err();
        assert!(
            error.contains("two: in the markdown for t.json, missing there"),
            "{error}"
        );
    }

    #[test]
    fn a_differing_name_or_tool_list_is_reported() {
        let error = run(json("http").replace("\"Vendor B\"", "\"Vendor C\"")).unwrap_err();
        assert!(error.starts_with("two:"), "{error}");
        let error = run(json("http").replace("search; fetch\"", "search\"")).unwrap_err();
        assert!(error.starts_with("one:"), "{error}");
    }

    #[test]
    fn a_row_with_dashes_in_its_text_is_still_compared() {
        let error = run(json("http").replace("read --- or send", "read")).unwrap_err();
        assert!(error.starts_with("two:"), "{error}");
    }

    #[test]
    fn a_table_without_a_separator_is_reported() {
        let md = MD.replacen(
            "|---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
            "",
            1,
        );
        let md = [("t.md".to_string(), "t.json".to_string(), md)];
        let error = compare(&md, &[("t.json".to_string(), json("http"))]).unwrap_err();
        assert!(error.contains("no separator row"), "{error}");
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
