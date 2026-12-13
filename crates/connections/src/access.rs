// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which connections each app's sessions may reach.
//!
//! An app's sessions reach a connection only when the app's approved
//! manifest names the connection's catalogue key among its
//! `capabilities.connections` (each entry's `provider`). Absent means
//! denied: an app whose manifest names none reaches none, and a
//! connection without a key (a custom server) is reached by the shell's
//! own sessions only. The shell's sessions (owner `shell`) reach every
//! connection. The key is the one the shell added the connection with
//! (only the shell adds connections), so the person decides which
//! connection stands for a provider. The list is read each time it is
//! asked, so a new approval counts from the next call on.

use std::sync::Arc;

use crate::Connection;

/// What one owner's sessions may reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Allowed {
    /// Every connection: the shell's own sessions.
    Every,
    /// Only connections whose catalogue key is one of these.
    Keys(Vec<String>),
}

impl Allowed {
    /// Nothing at all.
    pub fn none() -> Self {
        Allowed::Keys(Vec::new())
    }

    /// Whether `connection` is reached.
    pub fn admits(&self, connection: &Connection) -> bool {
        match self {
            Allowed::Every => true,
            Allowed::Keys(keys) => connection
                .key
                .as_ref()
                .is_some_and(|key| keys.iter().any(|k| k == key)),
        }
    }
}

/// Answers which connections an owner's sessions may reach.
pub trait Access: Send + Sync {
    /// What the sessions of `owner` (an app id, or `shell`) may reach.
    fn allowed(&self, owner: &str) -> Allowed;
}

/// Every owner reaches every connection: for hosts with no apps of their
/// own (tests of other behaviour, a scripted host).
pub struct Everyone;

impl Access for Everyone {
    fn allowed(&self, _owner: &str) -> Allowed {
        Allowed::Every
    }
}

/// The engine's rule, from the approved apps' manifests.
pub struct Approved(pub Arc<broker::Apps>);

impl Access for Approved {
    fn allowed(&self, owner: &str) -> Allowed {
        if owner == broker::apps::RESERVED_SHELL_ID {
            return Allowed::Every;
        }
        // A grants store that cannot be read reaches nothing (logged by
        // `manifests`), never everything.
        let Ok(manifests) = self.0.manifests() else {
            return Allowed::none();
        };
        match manifests.into_iter().find(|m| m.id == owner) {
            Some(manifest) => Allowed::Keys(
                manifest
                    .capabilities
                    .connections
                    .into_iter()
                    .map(|c| c.provider)
                    .collect(),
            ),
            None => Allowed::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Server, State};

    fn connection(key: Option<&str>) -> Connection {
        Connection {
            id: "c1".into(),
            name: "Notes".into(),
            key: key.map(str::to_string),
            server: Server::Remote {
                url: "https://notes.example/mcp".into(),
            },
            state: State::Ready,
            error: None,
            tools: 1,
        }
    }

    #[test]
    fn a_key_must_be_named_and_a_custom_connection_is_the_shells_only() {
        let named = Allowed::Keys(vec!["notes".into()]);
        assert!(named.admits(&connection(Some("notes"))));
        assert!(!named.admits(&connection(Some("mail"))));
        assert!(!named.admits(&connection(None)));
        assert!(!Allowed::none().admits(&connection(Some("notes"))));
        assert!(Allowed::Every.admits(&connection(None)));
    }
}
