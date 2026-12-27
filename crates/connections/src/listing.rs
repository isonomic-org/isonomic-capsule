// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The catalogue as the person picks from it: every entry with facts
//! ([`crate::facts`]), each either available now or coming soon, with the
//! reason in plain words. An entry without facts is not listed: the window
//! never shows a connector it cannot describe, though a connection to it
//! still works as before.
//!
//! An entry is coming soon when its sign-in cannot be done by this copy of
//! the engine: its server has not been checked yet, or it needs an app
//! registered ahead of time and none is yet,
//! or its app takes a secret the build does not have or that a copy on a
//! person's computer cannot keep, or signs in through a relay the engine
//! does not have yet. Such an entry is
//! listed so the window can show it, and adding it is refused
//! ([`Connections::add`]) in the same words, as is its sign-in.
//! The window reads it with `connections.catalogue`, so it keeps no copy
//! of its own.

use crate::catalogue::{Auth, Catalogue, Entry};
use crate::facts::ConnectorFacts;
use crate::Connections;

/// Whether an entry can be added now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Available,
    /// Listed, but not yet possible: `reason` says why.
    ComingSoon {
        reason: String,
    },
}

/// One entry of the catalogue, as listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub entry: Entry,
    pub facts: ConnectorFacts,
    pub availability: Availability,
}

impl Catalogue {
    /// Every entry with facts, in the catalogue's order, with whether it
    /// is available.
    pub fn listing(&self) -> Vec<Listed> {
        self.entries()
            .iter()
            .filter_map(|entry| {
                let facts = self.facts().of(&entry.key)?;
                Some(Listed {
                    availability: self.availability(entry),
                    facts: facts.clone(),
                    entry: entry.clone(),
                })
            })
            .collect()
    }

    /// Whether `entry` can be signed in to by this copy of the engine.
    pub fn availability(&self, entry: &Entry) -> Availability {
        let usable = match &entry.auth {
            _ if entry.unchecked => Err(entry.not_checked()),
            Auth::AppNeeded { .. } => Err(entry.app_needed()),
            Auth::Registered { .. } => self.registered_usable(entry),
            _ => Ok(()),
        };
        match usable {
            Ok(()) => Availability::Available,
            Err(reason) => Availability::ComingSoon { reason },
        }
    }

    /// Whether `entry`'s registered client can be signed in with.
    fn registered_usable(&self, entry: &Entry) -> Result<(), String> {
        match self.client_of(entry) {
            Some(client) => client.usable(&entry.name),
            // Refused when the catalogue is read; kept apart all the same.
            None => Err(format!(
                "{} needs a sign-in this version of Isonomic cannot do yet.",
                entry.name
            )),
        }
    }
}

impl Connections {
    /// The engine's catalogue, as the person picks from it.
    pub fn catalogue(&self) -> Vec<Listed> {
        self.options.catalogue.listing()
    }
}

#[cfg(test)]
#[path = "listing_tests.rs"]
mod tests;
