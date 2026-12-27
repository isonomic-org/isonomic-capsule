// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `cargo xtask connectors-check`: for each catalogue entry, ask its server
//! what it takes, over the network. Run by hand only; never part of
//! `cargo test` or CI.
//!
//! For each entry's address (each regional one too; a template has none of
//! its own) it sends `initialize` without a token, then reads the
//! protected-resource metadata (from the refusal's `resource_metadata`,
//! beside the server's path, or at its root) and the authorization
//! server's metadata. It reports:
//! - registration: whether the sign-in server takes registrations, a client
//!   id metadata document, both or neither;
//! - transport: how the server answered a POST (JSON, an event stream, a
//!   refusal asking for a sign-in, or something else);
//! - revision: the protocol revision the server agreed to, when it answered
//!   without a sign-in.
//!
//! An entry is flagged, and the command fails, when its server does not
//! answer as the entry says: it could not be reached or answered with
//! something else; its transport is not the entry's (an `sse` entry is
//! asked with a GET for its event stream); an `open` entry's server asks
//! for a sign-in; a `register` entry's sign-in server takes no
//! registrations; or an `app_needed` entry's sign-in server gives no
//! metadata, or takes registrations (it needs no app, so it can be
//! `register`).

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

const MAX: u64 = 1 << 20;

struct Report {
    transport: String,
    revision: String,
    registration: String,
    takes_registration: bool,
}

/// Check every entry under `crates/connections/catalogue` of `root`.
pub fn check(root: &Path) -> Result<(), String> {
    let dir = root.join("crates/connections/catalogue");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(20))
        .build();
    let mut flagged = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
        let data: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let entries = data["entries"].as_array().cloned().unwrap_or_default();
        for entry in entries {
            let key = entry["key"].as_str().unwrap_or("?");
            let auth = entry["auth"]["kind"].as_str().unwrap_or("?");
            let sse = entry["transport"].as_str() == Some("sse");
            let server = &entry["server"];
            // One address, or one per region; a template's are the
            // person's own, so there is nothing to ask.
            let addresses: Vec<(String, &str)> = match server["url"].as_str() {
                Some(url) => vec![(key.to_string(), url)],
                None => (server["regions"].as_array().into_iter().flatten())
                    .filter_map(|r| {
                        Some((format!("{key} {}", r["name"].as_str()?), r["url"].as_str()?))
                    })
                    .collect(),
            };
            if addresses.is_empty() {
                println!("{key}: a template; the address is the person's own");
            }
            for (label, url) in addresses {
                let r = probe(&agent, url, sse);
                let mismatch = mismatch(auth, &r);
                println!(
                    "{label}: transport={} revision={} registration={} auth={auth}{}",
                    r.transport,
                    r.revision,
                    r.registration,
                    if mismatch { "  << does not match" } else { "" }
                );
                if mismatch {
                    flagged.push(label);
                }
            }
        }
    }
    if flagged.is_empty() {
        Ok(())
    } else {
        Err(format!("entries to correct: {}", flagged.join(", ")))
    }
}

/// Whether the server's answers differ from what the entry says.
fn mismatch(auth: &str, r: &Report) -> bool {
    let answered = r.transport.starts_with("http") || r.transport.starts_with("sse");
    let asks = r.transport.ends_with("(asks for a sign-in)");
    let metadata = r.takes_registration || r.registration.starts_with("metadata document");
    !answered
        || match auth {
            "open" => asks,
            "register" => !r.takes_registration,
            "app_needed" => r.takes_registration || !(asks || metadata),
            _ => false,
        }
}

/// An answer's status, headers we need and body, error statuses included.
struct Answer {
    status: u16,
    content_type: String,
    challenge: Option<String>,
    body: String,
}

fn answer(result: Result<ureq::Response, ureq::Error>) -> Option<Answer> {
    let response = match result {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(_) => return None,
    };
    let status = response.status();
    let content_type = response.header("content-type").unwrap_or("").to_string();
    let challenge = response.header("www-authenticate").map(str::to_string);
    let mut body = String::new();
    let _ = response.into_reader().take(MAX).read_to_string(&mut body);
    Some(Answer {
        status,
        content_type,
        challenge,
        body,
    })
}

fn get_json(agent: &ureq::Agent, url: &str) -> Option<Value> {
    let got = answer(agent.get(url).set("accept", "application/json").call())?;
    if got.status != 200 {
        return None;
    }
    serde_json::from_str(&got.body).ok()
}

/// `origin/.well-known/<name><path>`.
fn well_known(url: &str, name: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.trim_end_matches('/');
    let path = if path.is_empty() {
        String::new()
    } else {
        format!("/{path}")
    };
    Some(format!("{scheme}://{host}/.well-known/{name}{path}"))
}

fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split('/').next()?;
    Some(format!("{scheme}://{host}"))
}

fn resource_metadata(challenge: &str) -> Option<String> {
    let at = challenge.find("resource_metadata=")? + "resource_metadata=".len();
    let rest = &challenge[at..];
    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => rest.split([',', ' ']).next()?,
    };
    Some(value.to_string()).filter(|v| !v.is_empty())
}

/// The protocol revision in an `initialize` answer, JSON or an event
/// stream.
fn revision(body: &str) -> Option<String> {
    let from = |text: &str| {
        let v: Value = serde_json::from_str(text).ok()?;
        v["result"]["protocolVersion"].as_str().map(str::to_string)
    };
    from(body).or_else(|| {
        body.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .find_map(|d| from(d.trim()))
    })
}

/// How an `sse` server answers a GET for its event stream.
fn stream(agent: &ureq::Agent, url: &str) -> String {
    let got = agent.get(url).set("accept", "text/event-stream").call();
    let (status, content_type) = match got {
        Ok(r) => (
            r.status(),
            r.header("content-type").unwrap_or("").to_string(),
        ),
        Err(ureq::Error::Status(code, _)) => (code, String::new()),
        Err(_) => return "unreachable".into(),
    };
    match status {
        200 if content_type.starts_with("text/event-stream") => "sse (event stream)".into(),
        401 | 403 => "sse (asks for a sign-in)".into(),
        other => format!("other ({other})"),
    }
}

fn probe(agent: &ureq::Agent, url: &str, sse: bool) -> Report {
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "Isonomic", "version": "check"}}});
    let sent = agent
        .post(url)
        .set("accept", "application/json, text/event-stream")
        .set("content-type", "application/json")
        .send_string(&hello.to_string());
    let mut report = Report {
        transport: "unreachable".into(),
        revision: "-".into(),
        registration: "-".into(),
        takes_registration: false,
    };
    let mut hint = None;
    if let Some(got) = answer(sent) {
        report.transport = match got.status {
            200 if got.content_type.starts_with("text/event-stream") => "http (event stream)",
            200 => "http (json)",
            401 | 403 => "http (asks for a sign-in)",
            _ => "other",
        }
        .to_string();
        if report.transport == "other" {
            report.transport = format!("other ({})", got.status);
        }
        if got.status == 200 {
            report.revision = revision(&got.body).unwrap_or_else(|| "?".into());
        } else {
            report.revision = "after sign-in".into();
        }
        hint = got.challenge.as_deref().and_then(resource_metadata);
    }
    if sse {
        report.transport = stream(agent, url);
        report.revision = "-".into();
    }
    let mut candidates: Vec<String> = hint.into_iter().collect();
    candidates.extend(well_known(url, "oauth-protected-resource"));
    candidates.extend(origin(url).map(|o| format!("{o}/.well-known/oauth-protected-resource")));
    let resource = candidates.iter().find_map(|c| get_json(agent, c));
    let issuer = resource
        .as_ref()
        .and_then(|m| m["authorization_servers"][0].as_str().map(str::to_string))
        .or_else(|| origin(url));
    let Some(issuer) = issuer else {
        return report;
    };
    let server = [
        well_known(&issuer, "oauth-authorization-server"),
        well_known(&issuer, "openid-configuration"),
        Some(format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        )),
    ]
    .into_iter()
    .flatten()
    .find_map(|c| get_json(agent, &c));
    let Some(server) = server else {
        report.registration = "no sign-in server metadata".into();
        return report;
    };
    let registers = server["registration_endpoint"].is_string();
    let document = server["client_id_metadata_document_supported"] == json!(true);
    report.takes_registration = registers;
    report.registration = match (registers, document) {
        (true, true) => "registration, metadata document",
        (true, false) => "registration",
        (false, true) => "metadata document",
        (false, false) => "neither",
    }
    .into();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(transport: &str, registration: &str, takes: bool) -> Report {
        Report {
            transport: transport.into(),
            revision: "-".into(),
            registration: registration.into(),
            takes_registration: takes,
        }
    }

    #[test]
    fn an_entry_is_flagged_when_its_server_answers_otherwise() {
        let asks = "http (asks for a sign-in)";
        let none = "no sign-in server metadata";
        let cases = [
            ("open", report("http (json)", none, false), false),
            ("open", report(asks, "registration", true), true),
            ("open", report("unreachable", "-", false), true),
            ("register", report(asks, "registration", true), false),
            ("register", report(asks, "neither", false), true),
            ("app_needed", report(asks, "neither", false), false),
            ("app_needed", report(asks, "registration", true), true),
            ("app_needed", report("unreachable", "-", false), true),
            ("app_needed", report("other (404)", none, false), true),
            ("open", report("sse (event stream)", none, false), false),
            (
                "open",
                report("sse (asks for a sign-in)", none, false),
                true,
            ),
        ];
        for (auth, r, flagged) in cases {
            assert_eq!(mismatch(auth, &r), flagged, "{auth} {}", r.transport);
        }
    }
}
