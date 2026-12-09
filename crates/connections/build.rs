// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Compiles in the installed-app secrets of the registered clients in
//! `oauth-clients.json`: for each client whose `secret` is
//! `installed-app`, the value of `ISONOMIC_OAUTH_<CLIENT>_SECRET` when the
//! engine is built, if it is set. Nothing is written when it is not, and
//! no secret is ever in the repository.

use std::path::Path;

fn main() {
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
    let dest =
        Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR is set")).join("oauth_secrets.rs");
    std::fs::write(dest, out).expect("the secrets file is written");
}
