// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The connector catalogue: tool servers the engine knows by key, compiled
//! in from the data files under `crates/connections/catalogue/`.
//!
//! An entry names a server's address (one, one per region, or a template
//! the person fills in), its transport, how it is signed in to (its auth
//! profile) and the scopes to ask for. A connection whose key is an
//! entry's and whose server is one of that entry's addresses (the same
//! scheme, host, port and path, or the template with each filled part
//! checked against its pattern) is signed in to as the entry says. Any
//! other connection, including one with a known key and another address,
//! is a plain custom connection: an entry's auth details never go to a
//! host that is not the entry's own.
//!
//! An entry may mark tools as acting even when their server says they only
//! read. It can never mark a tool as only reading.

use std::sync::{Arc, OnceLock};

use reqwest::header::HeaderName;
use reqwest::Url;
use serde::Deserialize;

use crate::clients::{Client, Clients};
use crate::facts::Facts;
pub use crate::template::{Kind, Part, Template};
use crate::{http, oauth, Server, ToolInfo};

// The built-in data files, one per group of connectors
// (`FILES: [(&str, &str); N]`, each its name and text), written by the
// build script from every file under `catalogue/`: the files that give an
// `order` first, by it, then the rest by name.
include!(concat!(env!("OUT_DIR"), "/catalogue_files.rs"));

/// Where an entry's server is.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Address {
    /// One address for everyone.
    Url(String),
    /// Several addresses, one per region (a main one and an EU one, say):
    /// the person picks one, and any of them is the entry's.
    Regions(Vec<Region>),
    /// An address with parts the person fills in (their account or
    /// workspace), matched against the template (see [`Template`]).
    Template(Template),
}

/// One of an entry's regional addresses.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    /// What the person picks, such as `US` or `EU`.
    pub name: String,
    pub url: String,
}

impl Address {
    /// Whether `raw`, a connection's server address, is this one: each
    /// fixed address compared whole (scheme, host, port and path), a
    /// template's filled parts checked against their patterns.
    fn admits(&self, raw: &str) -> bool {
        let Ok(given) = Url::parse(raw) else {
            return false;
        };
        let at = |known: &str| Url::parse(known).is_ok_and(|k| same_place(&k, &given));
        match self {
            Address::Url(known) => at(known),
            Address::Regions(regions) => regions.iter().any(|r| at(&r.url)),
            Address::Template(template) => template.matches(raw, &given),
        }
    }
}

/// How the engine speaks to an entry's server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// Each message a POST, answered with JSON or an event stream.
    Http,
    /// The older event-stream transport: a GET stream whose first
    /// `endpoint` event names where to POST, each answer an event on the
    /// stream (see [`crate::sse`]).
    Sse,
}

/// How a connection to an entry's server is signed in to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Auth {
    /// A browser sign-in, the engine registering itself with the sign-in
    /// server each time.
    Register,
    /// A browser sign-in with an app registered ahead of time: `client`
    /// names it in `oauth-clients.json`.
    Registered { client: String },
    /// A browser sign-in whose client id is the address of a client id
    /// metadata document, `url`, when the sign-in server takes those; the
    /// engine registers itself as for `Register` when it does not.
    MetadataDocument { url: String },
    /// A token the person pastes, sent in `header`: as `Bearer <token>`
    /// when that is `authorization`, as given otherwise. `how_to_get` says
    /// in plain words where to get one.
    Token { header: String, how_to_get: String },
    /// Nothing to sign in to.
    Open,
    /// A browser sign-in that needs an app registered ahead of time with
    /// the vendor, and none is registered yet: listed as coming soon, and
    /// a sign-in is refused. `register_at` is the vendor's page where the
    /// app is registered. Once it is, the entry becomes `Registered`.
    AppNeeded { register_at: String },
}

/// One known tool server.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub key: String,
    pub name: String,
    pub vendor: String,
    pub server: Address,
    pub transport: Transport,
    pub auth: Auth,
    /// The scopes a sign-in asks for. Empty: the ones the server lists.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Tools taken to act even when their server says they only read.
    #[serde(default)]
    pub acts: Vec<String>,
    /// Its file says its server has not been checked yet (`"checked":
    /// false`): listed as coming soon, and a sign-in is refused.
    #[serde(skip)]
    pub unchecked: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    #[allow(dead_code)]
    copyright: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    license: Option<String>,
    version: u32,
    /// Where the file comes in the listing, before files without one
    /// (read by the build script).
    #[serde(default)]
    #[allow(dead_code)]
    order: Option<u32>,
    /// False when the file's servers have not been through
    /// `cargo xtask connectors-check` yet.
    #[serde(default = "yes")]
    checked: bool,
    entries: Vec<Entry>,
}

fn yes() -> bool {
    true
}

/// The entries the engine knows.
#[derive(Clone, Debug)]
pub struct Catalogue {
    entries: Arc<[Entry]>,
    clients: Clients,
    /// What a person reads about each entry; only an entry with facts is
    /// listed.
    facts: Facts,
}

impl Default for Catalogue {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Catalogue {
    /// The entries and their facts compiled into the engine.
    pub fn builtin() -> Self {
        static BUILT: OnceLock<Catalogue> = OnceLock::new();
        BUILT
            .get_or_init(|| {
                Self::parse(&FILES)
                    .and_then(|catalogue| catalogue.with_facts(Facts::builtin()))
                    .expect("the built-in catalogue is valid (catalogue::tests)")
            })
            .clone()
    }

    /// No entries: every connection is a custom one.
    pub fn empty() -> Self {
        Self {
            entries: Arc::from(Vec::new()),
            clients: Clients::default(),
            facts: Facts::none(),
        }
    }

    /// Read and check data files, each given as (name, text), with the
    /// built-in registered clients and no facts.
    pub fn parse(files: &[(&str, &str)]) -> Result<Self, String> {
        Self::parse_with(files, Clients::builtin())
    }

    /// Read and check data files with `clients` as the registered clients
    /// their entries may name.
    pub fn parse_with(files: &[(&str, &str)], clients: Clients) -> Result<Self, String> {
        let mut entries: Vec<Entry> = Vec::new();
        for (name, text) in files {
            let file: File = serde_json::from_str(text).map_err(|e| format!("{name}: {e}"))?;
            if file.version != 1 {
                return Err(format!("{name}: version {} is not 1", file.version));
            }
            for mut entry in file.entries {
                entry.unchecked = !file.checked;
                check(&entry, &clients).map_err(|e| format!("{name}: {}: {e}", entry.key))?;
                if entries.iter().any(|e| e.key == entry.key) {
                    return Err(format!("{name}: {}: the key is listed twice", entry.key));
                }
                entries.push(entry);
            }
        }
        Ok(Self {
            entries: Arc::from(entries),
            clients,
            facts: Facts::none(),
        })
    }

    /// The same entries described by `facts`, each of which must be for
    /// one of them, and not one whose address the person fills in: the
    /// wire has no way to carry a template yet.
    pub fn with_facts(mut self, facts: Facts) -> Result<Self, String> {
        for key in facts.keys() {
            match self.get(key).map(|entry| &entry.server) {
                None => return Err(format!("{key}: facts for no catalogue entry")),
                Some(Address::Template(_)) => {
                    return Err(format!("{key}: an address template is not listed yet"))
                }
                Some(_) => {}
            }
        }
        self.facts = facts;
        Ok(self)
    }

    /// What a person reads about each entry.
    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.key == key)
    }

    /// The registered clients the entries may name.
    pub fn clients(&self) -> &Clients {
        &self.clients
    }

    /// The registered client an entry signs in with, if it names one.
    pub(crate) fn client_of(&self, entry: &Entry) -> Option<&Client> {
        match &entry.auth {
            Auth::Registered { client } => self.clients.get(client),
            _ => None,
        }
    }

    /// The entry a connection is signed in to as: the entry for `key`, if
    /// `server` is that entry's address. None means a custom connection.
    pub fn lookup(&self, key: Option<&str>, server: &Server) -> Option<&Entry> {
        let entry = self.get(key?)?;
        let Server::Remote { url } = server else {
            return None;
        };
        entry.server.admits(url).then_some(entry)
    }

    /// The same entries with their addresses, and their registered
    /// clients' issuers, moved to `origin`, which must be
    /// `http://127.0.0.1:<port>`: for tests against servers on this
    /// computer. Paths stay as they are; templates stay where they are,
    /// since their hosts are the person's.
    pub fn rebased(&self, origin: &str) -> Result<Self, String> {
        let base = Url::parse(origin).map_err(|e| format!("{origin}: {e}"))?;
        let loopback = base.scheme() == "http"
            && base.host_str() == Some("127.0.0.1")
            && base.port().is_some()
            && base.path() == "/"
            && plain(&base);
        if !loopback {
            return Err(format!("{origin}: not http://127.0.0.1:<port>"));
        }
        let moved = |url: &str| -> Result<String, String> {
            let path = Url::parse(url)
                .map_err(|e| e.to_string())?
                .path()
                .to_string();
            let mut moved = base.clone();
            moved.set_path(&path);
            Ok(moved.into())
        };
        let mut entries = self.entries.to_vec();
        for entry in &mut entries {
            match &mut entry.server {
                Address::Url(url) => *url = moved(url)?,
                Address::Regions(regions) => {
                    for region in regions {
                        region.url = moved(&region.url)?;
                    }
                }
                Address::Template(_) => {}
            }
        }
        Ok(Self {
            entries: Arc::from(entries),
            clients: self.clients.moved(moved)?,
            facts: self.facts.clone(),
        })
    }
}

impl Entry {
    /// Refused in plain words when the entry is not signed in to in the
    /// browser.
    pub(crate) fn may_sign_in(&self) -> Result<(), String> {
        if self.unchecked {
            return Err(self.not_checked());
        }
        match &self.auth {
            Auth::Register | Auth::Registered { .. } | Auth::MetadataDocument { .. } => Ok(()),
            Auth::Token { how_to_get, .. } => Err(format!(
                "{} takes a token, not a sign-in. {how_to_get}",
                self.name
            )),
            Auth::Open => Err(format!("{} needs no sign-in.", self.name)),
            Auth::AppNeeded { .. } => Err(self.app_needed()),
        }
    }

    /// Why an entry whose server has not been checked yet is not offered,
    /// in the words its sign-in is refused with.
    pub(crate) fn not_checked(&self) -> String {
        format!(
            "{} is not checked with its server yet, so this version of Isonomic \
             does not offer it.",
            self.name
        )
    }

    /// Why an entry that needs an app registered ahead of time cannot be
    /// signed in to yet, in the words its sign-in is refused with.
    pub(crate) fn app_needed(&self) -> String {
        format!(
            "{} needs an app registered with {} first, and this version of Isonomic \
             does not have one yet.",
            self.name, self.vendor
        )
    }

    /// The scopes a sign-in asks for, in place of the server's own list:
    /// the entry's, else its registered client's.
    pub(crate) fn scope(&self, endpoints: &mut oauth::Endpoints, client: Option<&Client>) {
        if !self.scopes.is_empty() {
            endpoints.scopes = self.scopes.clone();
        } else if let Some(client) = client.filter(|c| !c.scopes.is_empty()) {
            endpoints.scopes = client.scopes.clone();
        }
    }

    /// How a pasted token is sent.
    pub(crate) fn pasted(&self, token: String) -> Arc<dyn http::Bearer> {
        match &self.auth {
            Auth::Token { header, .. } if !header.eq_ignore_ascii_case("authorization") => {
                match HeaderName::from_bytes(header.as_bytes()) {
                    Ok(header) => Arc::new(http::InHeader { header, token }),
                    Err(_) => Arc::new(http::Pasted(token)),
                }
            }
            _ => Arc::new(http::Pasted(token)),
        }
    }

    /// Mark the entry's acting tools as acting. Never the reverse.
    pub(crate) fn mark(&self, tools: &mut [ToolInfo]) {
        for tool in tools {
            if self.acts.contains(&tool.name) {
                tool.read_only = false;
            }
        }
    }
}

/// No user name, password, query or fragment.
fn plain(url: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

/// The same scheme, host, port and path (a trailing `/` aside), and
/// nothing more in `given`.
pub(crate) fn same_place(known: &Url, given: &Url) -> bool {
    known.scheme() == given.scheme()
        && known.host_str().is_some()
        && known.host_str() == given.host_str()
        && known.port_or_known_default() == given.port_or_known_default()
        && known.path().trim_end_matches('/') == given.path().trim_end_matches('/')
        && plain(given)
}

/// An entry's address: `https://`, a host, and no credentials, query or
/// fragment.
pub(crate) fn check_address(address: &str) -> Result<(), String> {
    let url = Url::parse(address).map_err(|e| format!("{address}: {e}"))?;
    if url.scheme() != "https" || url.host_str().is_none() || !address.starts_with("https://") {
        return Err(format!("{address}: not an https:// address"));
    }
    if !plain(&url) {
        return Err(format!(
            "{address}: carries credentials, a query or a fragment"
        ));
    }
    Ok(())
}

fn check(entry: &Entry, clients: &Clients) -> Result<(), String> {
    let key_ok = !entry.key.is_empty()
        && entry
            .key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !key_ok {
        return Err("a key is lower-case letters, digits and dashes".into());
    }
    if entry.name.trim().is_empty() || entry.vendor.trim().is_empty() {
        return Err("no name or vendor".into());
    }
    match &entry.server {
        Address::Url(url) => check_address(url)?,
        Address::Regions(regions) => check_regions(regions)?,
        Address::Template(template) => template.check()?,
    }
    if let Auth::Token { header, how_to_get } = &entry.auth {
        HeaderName::from_bytes(header.as_bytes()).map_err(|_| format!("{header}: no header"))?;
        if how_to_get.trim().is_empty() {
            return Err("a token entry says where to get one".into());
        }
    }
    match &entry.auth {
        Auth::Registered { client } if clients.get(client).is_none() => {
            return Err(format!("{client}: no such registered client"));
        }
        Auth::MetadataDocument { url } => check_address(url)?,
        Auth::AppNeeded { register_at } => check_address(register_at)?,
        _ => {}
    }
    if entry.scopes.iter().any(|s| s.is_empty() || s.contains(' ')) {
        return Err("a scope is one word".into());
    }
    Ok(())
}

/// At least two regions, each named once, each at its own address.
fn check_regions(regions: &[Region]) -> Result<(), String> {
    if regions.len() < 2 {
        return Err("regions are two or more; one address is a url".into());
    }
    for (i, region) in regions.iter().enumerate() {
        if region.name.trim().is_empty() {
            return Err("a region has a name".into());
        }
        check_address(&region.url)?;
        let earlier = &regions[..i];
        if earlier
            .iter()
            .any(|r| r.name == region.name || r.url == region.url)
        {
            return Err(format!("{}: a region is listed twice", region.name));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "catalogue_tests.rs"]
mod tests;
