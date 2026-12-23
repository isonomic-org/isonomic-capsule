// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The catalogue as the person picks from it: every entry, each either
//! available now or coming soon, with the reason in plain words.
//!
//! An entry is coming soon when its sign-in cannot be done by this copy of
//! the engine: its app registered ahead of time takes a secret the build
//! does not have or that a copy on a person's computer cannot keep, or
//! signs in through a relay the engine does not have yet. Such an entry is
//! listed so the window can show it, and adding it is refused
//! ([`Connections::add`] already refuses its sign-in in the same words).
//! This is the engine's half of serving the catalogue to the window, so
//! the window keeps no copy of its own; the call that carries it is not on
//! the wire yet.

use crate::catalogue::{Auth, Catalogue, Entry};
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
    pub availability: Availability,
}

impl Catalogue {
    /// Every entry, in the catalogue's order, with whether it is available.
    pub fn listing(&self) -> Vec<Listed> {
        self.entries()
            .iter()
            .map(|entry| Listed {
                availability: self.availability(entry),
                entry: entry.clone(),
            })
            .collect()
    }

    /// Whether `entry` can be signed in to by this copy of the engine.
    pub fn availability(&self, entry: &Entry) -> Availability {
        let Auth::Registered { .. } = entry.auth else {
            return Availability::Available;
        };
        let usable = match self.client_of(entry) {
            Some(client) => client.usable(&entry.name),
            // Refused when the catalogue is read; kept apart all the same.
            None => Err(format!(
                "{} needs a sign-in this version of Isonomic cannot do yet.",
                entry.name
            )),
        };
        match usable {
            Ok(()) => Availability::Available,
            Err(reason) => Availability::ComingSoon { reason },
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
