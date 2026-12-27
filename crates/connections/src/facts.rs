// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a person reads about a connector before connecting it, beside the
//! catalogue: one facts file per catalogue key under
//! `crates/connections/facts/` (its maker, a plain description, what it
//! reads and changes, how it signs in, its links), and the makers they
//! name in `crates/connections/makers.json`.
//!
//! Only an entry with facts is listed ([`crate::listing`]), so the window
//! never shows a connector it cannot describe. Every fact but the maker,
//! kind, category, line and description is optional; one that could not be
//! confirmed is left out.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use serde::Deserialize;

// Every facts file (`FILES: [(&str, &str); N]`, each its name and text),
// by name, written by the build script from `facts/`.
include!(concat!(env!("OUT_DIR"), "/facts_files.rs"));

const MAKERS: &str = include_str!("../makers.json");

/// Who makes a connector.
const KINDS: [&str; 3] = ["official", "community", "reference"];

/// The window's groups.
const CATEGORIES: [&str; 15] = [
    "Developer tools",
    "Data and databases",
    "Search and web",
    "Productivity",
    "Design",
    "Communication",
    "Knowledge and research",
    "Cloud and infrastructure",
    "Files and documents",
    "Money and payments",
    "On this computer",
    "Sales and marketing",
    "Automation",
    "Media",
    "Web3",
];

/// How a person signs in.
const SIGN_INS: [&str; 5] = [
    "browser",
    "browser-registered-app",
    "token",
    "account-address",
    "none",
];

const STATUSES: [&str; 4] = ["generally available", "beta", "preview", "archived"];

/// The longest `about`, in characters.
pub const ABOUT_CHARS: usize = 80;

/// Whether a mark may be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// The maker said yes to us.
    Granted,
    /// The maker's own published terms allow it.
    OpenTerms,
    NotAsked,
    Refused,
}

/// A mark and whether it may be shown.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Logo {
    pub permission: Permission,
    /// The maker's page with the terms for its marks.
    #[serde(default)]
    pub terms: Option<String>,
}

/// A connector's addresses, one button each.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Links {
    pub website: Option<String>,
    pub docs: Option<String>,
    pub source: Option<String>,
    pub licence: Option<String>,
    pub privacy: Option<String>,
}

impl Links {
    /// Each address there is, with its type, in button order.
    pub fn typed(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("website", &self.website),
            ("docs", &self.docs),
            ("source", &self.source),
            ("licence", &self.licence),
            ("privacy", &self.privacy),
        ]
        .into_iter()
        .filter_map(|(kind, url)| url.as_deref().map(|url| (kind, url)))
    }
}

/// What the catalogue records of one connector.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectorFacts {
    #[serde(default)]
    #[allow(dead_code)]
    copyright: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    license: Option<String>,
    version: u32,
    /// The catalogue entry it describes.
    pub key: String,
    /// Who makes it, by id in the makers file.
    pub maker: String,
    pub kind: String,
    pub category: String,
    /// One line, at most [`ABOUT_CHARS`] characters.
    pub about: String,
    pub description: String,
    #[serde(default)]
    pub reads: Vec<String>,
    #[serde(default)]
    pub changes: Vec<String>,
    #[serde(default)]
    pub sign_in: Option<String>,
    #[serde(default)]
    pub sign_in_note: Option<String>,
    #[serde(default)]
    pub plan_needed: Option<String>,
    #[serde(default)]
    pub links: Links,
    #[serde(default)]
    pub licence: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// The product's own mark, when it has one apart from its maker's.
    #[serde(default)]
    pub product_logo: Option<Logo>,
}

/// A maker's addresses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MakerLinks {
    pub website: Option<String>,
}

/// Who makes a connector.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Maker {
    pub id: String,
    pub name: String,
    /// The maker it belongs to, by id.
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub links: MakerLinks,
    pub logo: Logo,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MakersFile {
    #[serde(default)]
    #[allow(dead_code)]
    copyright: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    license: Option<String>,
    version: u32,
    makers: Vec<Maker>,
}

/// The connectors' facts and their makers, each checked.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    connectors: Arc<BTreeMap<String, ConnectorFacts>>,
    makers: Arc<BTreeMap<String, Maker>>,
}

impl Facts {
    /// The facts and makers compiled into the engine.
    pub fn builtin() -> Self {
        static BUILT: OnceLock<Facts> = OnceLock::new();
        BUILT
            .get_or_init(|| {
                Self::parse(&FILES, MAKERS).expect("the built-in facts are valid (facts::tests)")
            })
            .clone()
    }

    /// No facts: no entry is listed.
    pub fn none() -> Self {
        Self::default()
    }

    /// Read and check facts files, each given as (name, text), named
    /// `<key>.json`, and the makers file they draw on.
    pub fn parse(files: &[(&str, &str)], makers: &str) -> Result<Self, String> {
        let file: MakersFile = serde_json::from_str(makers).map_err(|e| format!("makers: {e}"))?;
        if file.version != 1 {
            return Err(format!("makers: version {} is not 1", file.version));
        }
        let mut by_id = BTreeMap::new();
        for maker in file.makers {
            if by_id.contains_key(&maker.id) {
                return Err(format!("makers: {} is listed twice", maker.id));
            }
            by_id.insert(maker.id.clone(), maker);
        }
        for maker in by_id.values() {
            check_maker(maker, &by_id).map_err(|e| format!("makers: {}: {e}", maker.id))?;
        }
        let mut connectors = BTreeMap::new();
        for (name, text) in files {
            let facts: ConnectorFacts =
                serde_json::from_str(text).map_err(|e| format!("{name}: {e}"))?;
            if *name != format!("{}.json", facts.key) {
                return Err(format!("{name}: holds the facts of {}", facts.key));
            }
            check(&facts, &by_id).map_err(|e| format!("{name}: {e}"))?;
            connectors.insert(facts.key.clone(), facts);
        }
        Ok(Self {
            connectors: Arc::new(connectors),
            makers: Arc::new(by_id),
        })
    }

    /// The facts of the catalogue entry `key`, if it has any.
    pub fn of(&self, key: &str) -> Option<&ConnectorFacts> {
        self.connectors.get(key)
    }

    /// Every key with facts, in order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.connectors.keys().map(String::as_str)
    }

    /// A maker by id.
    pub fn maker(&self, id: &str) -> Option<&Maker> {
        self.makers.get(id)
    }
}

fn check(facts: &ConnectorFacts, makers: &BTreeMap<String, Maker>) -> Result<(), String> {
    if facts.version != 1 {
        return Err(format!("version {} is not 1", facts.version));
    }
    if !makers.contains_key(&facts.maker) {
        return Err(format!("{}: no such maker", facts.maker));
    }
    one_of("kind", &facts.kind, &KINDS)?;
    one_of("category", &facts.category, &CATEGORIES)?;
    if let Some(sign_in) = &facts.sign_in {
        one_of("sign_in", sign_in, &SIGN_INS)?;
    }
    if let Some(status) = &facts.status {
        one_of("status", status, &STATUSES)?;
    }
    let about = facts.about.trim();
    if about.is_empty() || facts.about.chars().count() > ABOUT_CHARS {
        return Err(format!(
            "about is one line of 1 to {ABOUT_CHARS} characters"
        ));
    }
    let words = [&facts.description]
        .into_iter()
        .chain(&facts.reads)
        .chain(&facts.changes)
        .chain(&facts.sign_in_note)
        .chain(&facts.plan_needed)
        .chain(&facts.licence);
    for text in words {
        if text.trim().is_empty() {
            return Err("a fact given is never blank".into());
        }
    }
    for (_, url) in facts.links.typed() {
        web_address(url)?;
    }
    if let Some(logo) = &facts.product_logo {
        check_logo(logo)?;
    }
    Ok(())
}

fn check_maker(maker: &Maker, makers: &BTreeMap<String, Maker>) -> Result<(), String> {
    if maker.name.trim().is_empty() {
        return Err("no name".into());
    }
    if let Some(parent) = &maker.parent {
        if parent == &maker.id || !makers.contains_key(parent) {
            return Err(format!("{parent}: no such parent"));
        }
    }
    if let Some(website) = &maker.links.website {
        web_address(website)?;
    }
    check_logo(&maker.logo)
}

fn check_logo(logo: &Logo) -> Result<(), String> {
    logo.terms.as_deref().map_or(Ok(()), web_address)
}

fn one_of(field: &str, word: &str, words: &[&str]) -> Result<(), String> {
    if words.contains(&word) {
        Ok(())
    } else {
        Err(format!("{field} {word:?} is not one of {words:?}"))
    }
}

/// A page a button opens: `https://` and a host.
fn web_address(address: &str) -> Result<(), String> {
    let url = reqwest::Url::parse(address).map_err(|e| format!("{address}: {e}"))?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err(format!("{address}: not an https:// page"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "facts_tests.rs"]
mod tests;
