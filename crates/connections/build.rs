// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Writes three files the crate includes:
//! - `catalogue_files.rs`: every data file under `catalogue/`, by name, so
//!   a new file is compiled in without being listed anywhere else;
//! - `facts_files.rs`: every connector's facts file under `facts/`, the
//!   same way;
//! - `oauth_secrets.rs`: the installed-app secrets of the registered
//!   clients in `oauth-clients.json`: for each client whose `secret` is
//!   `installed-app`, the value of `ISONOMIC_OAUTH_<CLIENT>_SECRET` when
//!   the engine is built, if it is set. Nothing is written when it is not,
//!   and no secret is ever in the repository.

use std::path::Path;

fn main() {
    catalogue_files();
    facts_files();
    oauth_secrets();
}

/// `FILES: [(&str, &str); N]`, each data file's name and text: the files
/// that give an `order` first, by it, then the rest by name, so the
/// listing keeps the curated groups ahead of the rest.
fn catalogue_files() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("catalogue");
    let mut names = json_files(&dir);
    let order = |name: &String| {
        let text = std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        parsed["order"].as_u64().unwrap_or(u64::MAX)
    };
    names.sort_by_cached_key(|name| (order(name), name.clone()));
    write("catalogue_files.rs", &included(&dir, &names));
}

/// `FILES: [(&str, &str); N]`, each connector's facts file name and text,
/// by name.
fn facts_files() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("facts");
    let mut names = json_files(&dir);
    names.sort();
    write("facts_files.rs", &included(&dir, &names));
}

/// The `.json` files in `dir`, by file name, in no order.
fn json_files(dir: &Path) -> Vec<String> {
    println!("cargo:rerun-if-changed={}", dir.display());
    std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{} is readable: {e}", dir.display()))
        .map(|e| e.expect("a folder entry").file_name())
        .filter_map(|n| n.into_string().ok())
        .filter(|n| n.ends_with(".json"))
        .collect()
}

/// `FILES`, the named files of `dir` in the order given, each compiled in.
fn included(dir: &Path, names: &[String]) -> String {
    let mut out = format!("const FILES: [(&str, &str); {}] = [\n", names.len());
    for name in names {
        let path = dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        out.push_str(&format!(
            "    ({name:?}, include_str!({:?})),\n",
            path.display().to_string()
        ));
    }
    out.push_str("];\n");
    out
}

fn oauth_secrets() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oauth-clients.json");
    println!("cargo:rerun-if-changed={}", file.display());
    let text = std::fs::read_to_string(&file).expect("oauth-clients.json is readable");
    // A file that does not parse is reported by the crate's own checks;
    // here it simply gives no secrets.
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let clients = parsed["clients"].as_array().cloned().unwrap_or_default();
    let mut out = String::from("pub(crate) const SECRETS: &[(&str, &str)] = &[\n");
    for client in &clients {
        let (Some(name), Some("installed-app")) =
            (client["name"].as_str(), client["secret"].as_str())
        else {
            continue;
        };
        let upper = name.to_ascii_uppercase().replace('-', "_");
        let variable = format!("ISONOMIC_OAUTH_{upper}_SECRET");
        println!("cargo:rerun-if-env-changed={variable}");
        if let Ok(secret) = std::env::var(&variable) {
            if !secret.is_empty() {
                out.push_str(&format!("    ({name:?}, {secret:?}),\n"));
            }
        }
    }
    out.push_str("];\n");
    write("oauth_secrets.rs", &out);
}

fn write(name: &str, text: &str) {
    let dest = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR is set")).join(name);
    std::fs::write(dest, text).expect("a generated file is written");
}
