// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Apps registered ahead of time with a vendor's sign-in server, from
//! `oauth-clients.json` at the root of the repository, compiled in.
//!
//! A client names its vendor, its public client id, the sign-in server it
//! is registered with (its issuer), how the browser comes back (its
//! redirect style), the scopes to ask for and notes on its consent screen.
//! Client ids are public. No client secret is in the file: a client whose
//! vendor issues a secret to installed apps takes it when the engine is
//! built, from `ISONOMIC_OAUTH_<CLIENT>_SECRET`, and a client that needs a
//! confidential secret cannot be signed in with yet, saying so.

use std::sync::{Arc, OnceLock};

use serde::Deserialize;

/// The built-in client file.
const BUILTIN: &str = include_str!("../../../oauth-clients.json");

// The installed-app secrets given when the engine was built
// (`SECRETS: &[(client, secret)]`), written by the build script.
include!(concat!(env!("OUT_DIR"), "/oauth_secrets.rs"));

/// How the person's browser comes back after a sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Redirect {
    /// The engine's page on 127.0.0.1 at a port the system picks.
    LoopbackAnyPort,
    /// The engine's page on 127.0.0.1 at the port the engine is configured
    /// with (`Options::sign_in_port`).
    LoopbackFixed,
    /// An `https://` page that hands the code on to the engine's page.
    /// Declared, not yet supported: a sign-in with it is refused.
    HttpsRelay,
}

/// What secret, if any, a client takes at the token step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretKind {
    /// A public client: no secret.
    #[default]
    None,
    /// A secret the vendor issues to installed apps and does not treat as
    /// confidential: compiled in from `ISONOMIC_OAUTH_<CLIENT>_SECRET`.
    InstalledApp,
    /// A secret that must stay confidential: not usable from the engine.
    Confidential,
}

/// A client secret. Its `Debug` print never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[secret]")
    }
}

/// One app registered ahead of time.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    /// The client's name: lower-case letters, digits and dashes. Catalogue
    /// entries name their client by it.
    pub name: String,
    pub vendor: String,
    /// The public client id.
    pub client_id: String,
    /// The sign-in server the client is registered with. A sign-in with
    /// the client goes to this server only.
    pub issuer: String,
    pub redirect: Redirect,
    #[serde(default)]
    pub secret: SecretKind,
    /// The scopes to ask for when the entry names none.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// What the vendor's consent screen shows for the client.
    #[serde(default)]
    pub notes: String,
    /// The installed-app secret, when the engine was built with it.
    #[serde(skip)]
    given: Option<Secret>,
}

impl Client {
    /// The build-time variable an installed-app secret comes from.
    pub fn secret_variable(&self) -> String {
        secret_variable(&self.name)
    }

    /// Refused in plain words when a sign-in with this client cannot be
    /// done, for the service `service`.
    pub(crate) fn usable(&self, service: &str) -> Result<(), String> {
        let not_yet = || {
            format!(
                "{service} needs a sign-in this version of Isonomic cannot do yet. \
                 Paste a token from the service instead, if it offers one."
            )
        };
        match (self.secret, &self.given) {
            (SecretKind::Confidential, _) => return Err(not_yet()),
            (SecretKind::InstalledApp, None) => {
                return Err(format!(
                    "{service} cannot be signed in to from this copy of Isonomic: it was \
                     built without the app secret the sign-in needs."
                ))
            }
            _ => {}
        }
        if self.redirect == Redirect::HttpsRelay {
            return Err(not_yet());
        }
        Ok(())
    }

    /// The secret sent at the token step, if the client takes one.
    pub(crate) fn secret(&self) -> Option<String> {
        match self.secret {
            SecretKind::InstalledApp => self.given.as_ref().map(|s| s.0.clone()),
            _ => None,
        }
    }
}

/// `ISONOMIC_OAUTH_<CLIENT>_SECRET`, the client's name upper-cased with
/// its dashes as underscores.
pub fn secret_variable(name: &str) -> String {
    let upper = name.to_ascii_uppercase().replace('-', "_");
    format!("ISONOMIC_OAUTH_{upper}_SECRET")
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
    clients: Vec<Client>,
}

/// The registered clients the engine knows.
#[derive(Clone, Debug, Default)]
pub struct Clients(Arc<[Client]>);

impl Clients {
    /// The clients compiled into the engine, with the secrets it was built
    /// with.
    pub fn builtin() -> Self {
        static BUILT: OnceLock<Clients> = OnceLock::new();
        BUILT
            .get_or_init(|| {
                let given = |name: &str| {
                    SECRETS
                        .iter()
                        .find(|(client, _)| *client == name)
                        .map(|(_, secret)| secret.to_string())
                };
                Self::parse(BUILTIN, &given).expect("the built-in clients are valid (tests)")
            })
            .clone()
    }

    /// Read and check a client file. `secret` gives an installed-app
    /// client's secret by the client's name, if there is one.
    pub fn parse(text: &str, secret: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let file: File = serde_json::from_str(text).map_err(|e| format!("clients: {e}"))?;
        if file.version != 1 {
            return Err(format!("clients: version {} is not 1", file.version));
        }
        let mut clients: Vec<Client> = Vec::new();
        for mut client in file.clients {
            check(&client).map_err(|e| format!("clients: {}: {e}", client.name))?;
            if clients.iter().any(|c| c.name == client.name) {
                return Err(format!("clients: {}: listed twice", client.name));
            }
            if client.secret == SecretKind::InstalledApp {
                client.given = secret(&client.name).filter(|s| !s.is_empty()).map(Secret);
            }
            clients.push(client);
        }
        Ok(Self(Arc::from(clients)))
    }

    pub fn all(&self) -> &[Client] {
        &self.0
    }

    pub fn get(&self, name: &str) -> Option<&Client> {
        self.0.iter().find(|c| c.name == name)
    }

    /// The same clients with each issuer's origin replaced, for tests on
    /// this computer (see `Catalogue::rebased`).
    pub(crate) fn moved(
        &self,
        to: impl Fn(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        let mut clients = self.0.to_vec();
        for client in &mut clients {
            client.issuer = to(&client.issuer)?;
        }
        Ok(Self(Arc::from(clients)))
    }
}

fn check(client: &Client) -> Result<(), String> {
    let name_ok = !client.name.is_empty()
        && client
            .name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !name_ok {
        return Err("a name is lower-case letters, digits and dashes".into());
    }
    if client.vendor.trim().is_empty() {
        return Err("no vendor".into());
    }
    if client.client_id.is_empty() || client.client_id.chars().any(char::is_whitespace) {
        return Err("a client id is one word".into());
    }
    crate::catalogue::check_address(&client.issuer)?;
    if client
        .scopes
        .iter()
        .any(|s| s.is_empty() || s.contains(' '))
    {
        return Err("a scope is one word".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    fn one(fields: &str) -> String {
        format!(
            r#"{{"version": 1, "clients": [{{"name": "notes-app", "vendor": "Notes Inc",
                "client_id": "id-1.apps.notes.example", "issuer": "https://login.notes.example",
                {fields}}}]}}"#
        )
    }

    #[test]
    fn the_built_in_file_parses() {
        let built = Clients::builtin();
        for client in built.all() {
            assert!(client.secret != SecretKind::Confidential || client.secret().is_none());
        }
    }

    #[test]
    fn each_redirect_style_and_secret_kind_reads() {
        for (text, redirect) in [
            ("loopback-any-port", Redirect::LoopbackAnyPort),
            ("loopback-fixed", Redirect::LoopbackFixed),
            ("https-relay", Redirect::HttpsRelay),
        ] {
            let parsed = Clients::parse(&one(&format!(r#""redirect": "{text}""#)), &none).unwrap();
            assert_eq!(parsed.get("notes-app").unwrap().redirect, redirect);
        }
        let parsed = Clients::parse(
            &one(r#""redirect": "loopback-any-port", "secret": "confidential""#),
            &none,
        )
        .unwrap();
        assert_eq!(parsed.all()[0].secret, SecretKind::Confidential);
    }

    #[test]
    fn bad_clients_are_refused() {
        for fields in [
            r#""redirect": "somewhere""#,
            r#""redirect": "loopback-fixed", "secret": "kept""#,
            r#""redirect": "loopback-fixed", "client_secret": "s""#,
            r#""redirect": "loopback-fixed", "scopes": ["two words"]"#,
        ] {
            assert!(Clients::parse(&one(fields), &none).is_err(), "{fields}");
        }
        let plain = one(r#""redirect": "loopback-fixed""#);
        for (from, to) in [
            ("https://login.notes.example", "http://login.notes.example"),
            (
                "https://login.notes.example",
                "https://u:p@login.notes.example",
            ),
            ("notes-app", "Notes App"),
            ("id-1.apps.notes.example", "id 1"),
        ] {
            let text = plain.replace(from, to);
            assert!(Clients::parse(&text, &none).is_err(), "{to}");
        }
        let client = r#"{"name": "a", "vendor": "V", "client_id": "x",
            "issuer": "https://login.example", "redirect": "loopback-fixed"}"#;
        let twice = format!(r#"{{"version": 1, "clients": [{client}, {client}]}}"#);
        let error = Clients::parse(&twice, &none).unwrap_err();
        assert!(error.contains("twice"), "{error}");
    }

    #[test]
    fn a_secret_is_given_only_to_an_installed_app_client_and_never_shown() {
        let given = |name: &str| (name == "notes-app").then(|| "s3cret-value".to_string());
        let installed = one(r#""redirect": "loopback-any-port", "secret": "installed-app""#);
        let parsed = Clients::parse(&installed, &given).unwrap();
        let client = parsed.get("notes-app").unwrap();
        assert_eq!(client.secret().as_deref(), Some("s3cret-value"));
        assert!(client.usable("Notes").is_ok());
        assert!(!format!("{parsed:?}").contains("s3cret-value"));

        let public = one(r#""redirect": "loopback-any-port""#);
        let parsed = Clients::parse(&public, &given).unwrap();
        assert_eq!(parsed.all()[0].secret(), None);
    }

    #[test]
    fn a_client_that_cannot_sign_in_says_why() {
        let without = one(r#""redirect": "loopback-any-port", "secret": "installed-app""#);
        let error = Clients::parse(&without, &none).unwrap().all()[0]
            .usable("Notes")
            .unwrap_err();
        assert!(error.contains("built without the app secret"), "{error}");
        for fields in [
            r#""redirect": "loopback-any-port", "secret": "confidential""#,
            r#""redirect": "https-relay""#,
        ] {
            let error = Clients::parse(&one(fields), &none).unwrap().all()[0]
                .usable("Notes")
                .unwrap_err();
            assert!(error.contains("cannot do yet"), "{error}");
        }
    }

    #[test]
    fn the_secret_variable_is_the_name_upper_cased() {
        assert_eq!(
            secret_variable("notes-app"),
            "ISONOMIC_OAUTH_NOTES_APP_SECRET"
        );
    }
}
