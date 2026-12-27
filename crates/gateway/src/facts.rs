// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the model library's catalogue records of a model and of its maker,
//! as the wire says it: a catalogue entry's facts (kind, jobs, maker,
//! links, licence terms, languages, release day) and `models.maker`.
//!
//! The records ship with the engine (`Catalogue::builtin`); a newer list
//! arrives with an app update. A manifest entry gets facts only when it is
//! the built-in package itself, so a test catalogue's entry that happens to
//! share an id gets none, and the window shows only what it is told.

use std::sync::Arc;

use isonomic_model_library::model_catalogue::{self as library, Commercial as LibCommercial};
use isonomic_model_library::{Catalogue as Records, ModelEntry, Package};
use isonomic_proto::models::{
    Commercial, LicenceTerms, Link, LogoPermission, Maker, MakerLogo, ModelFacts,
};

/// The catalogue's records, shared by every reader.
#[derive(Clone)]
pub struct Facts {
    records: Option<Arc<Records>>,
}

impl Default for Facts {
    fn default() -> Self {
        Self::builtin()
    }
}

impl std::fmt::Debug for Facts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Facts")
            .field("records", &self.records.is_some())
            .finish()
    }
}

impl Facts {
    /// The records compiled into the model library.
    pub fn builtin() -> Self {
        Self::from_records(Records::builtin())
    }

    pub fn from_records(records: Records) -> Self {
        Self {
            records: Some(Arc::new(records)),
        }
    }

    /// No records: every entry has no facts and every maker is unknown.
    pub fn none() -> Self {
        Self { records: None }
    }

    /// The built-in package `entry` is, with its model, maker and licence.
    fn package<'a>(&'a self, entry: &ModelEntry) -> Option<Package<'a>> {
        let package = self.records.as_deref()?.package(&entry.meta.id)?;
        (package.entry == entry).then_some(package)
    }

    /// What the catalogue records of `entry`; empty for an entry it does
    /// not hold.
    pub fn of(&self, entry: &ModelEntry) -> ModelFacts {
        let Some(package) = self.package(entry) else {
            return ModelFacts::default();
        };
        let model = package.model;
        ModelFacts {
            kind: Some(kind_word(model.kind()).to_string()),
            jobs: model.jobs.iter().map(|j| j.as_str().to_string()).collect(),
            maker: Some(package.maker.id.clone()),
            links: model_links(&model.links),
            licence_terms: Some(licence_terms(package.licence)),
            languages: model.languages.clone(),
            released: model.released.clone(),
        }
    }

    /// Whether `entry` may be on the picked list: its licence allows
    /// commercial use without limits. A licence with limits is left for the
    /// person to weigh where they choose a model themselves. An entry the
    /// catalogue does not hold has no terms to read beyond its `license`,
    /// which says only whether commercial use is allowed; the library
    /// refuses an entry where it is not, so such an entry is picked.
    pub fn picked(&self, entry: &ModelEntry) -> bool {
        self.package(entry)
            .is_none_or(|p| p.licence.commercial == LibCommercial::Yes)
    }

    /// `models.maker`: who trained a model, by the id its facts name.
    pub fn maker(&self, id: &str) -> Option<Maker> {
        let maker = self.records.as_deref()?.maker(id)?;
        let mut answer = Maker::new(&maker.id, &maker.name);
        answer.parent = maker.parent.clone();
        answer.links = [
            ("website", &maker.website),
            ("code", &maker.github),
            ("hub", &maker.hugging_face),
        ]
        .into_iter()
        .filter_map(|(kind, url)| url.as_ref().map(|url| Link::new(kind, url)))
        .collect();
        answer.logo = maker.logo.as_ref().map(|logo| MakerLogo {
            permission: logo_permission(logo.permission),
            terms: logo.terms.clone(),
        });
        Some(answer)
    }
}

/// What `models.download` answers for a model not on the picked list.
pub(crate) fn licence_has_limits(id: &str) -> isonomic_proto::WireError {
    isonomic_proto::WireError::new(
        isonomic_proto::ErrorCode::Unsupported,
        format!("{id} is not offered: its licence sets limits on commercial use"),
    )
}

/// The wire's word for a kind, as the SDK lists them.
fn kind_word(kind: library::Kind) -> &'static str {
    match kind {
        library::Kind::Text => "text",
        library::Kind::Search => "search",
        library::Kind::Speech => "speech",
    }
}

/// A model's addresses, model card first; the wire calls a repository
/// `code`.
fn model_links(links: &library::Links) -> Vec<Link> {
    let optional = [
        ("website", &links.website),
        ("code", &links.github),
        ("paper", &links.paper),
        ("announcement", &links.announcement),
    ];
    std::iter::once(Link::new("model_card", &links.model_card))
        .chain(
            optional
                .into_iter()
                .filter_map(|(kind, url)| url.as_ref().map(|url| Link::new(kind, url))),
        )
        .collect()
}

fn licence_terms(licence: &library::Licence) -> LicenceTerms {
    let commercial = match licence.commercial {
        LibCommercial::Yes => Commercial::Yes,
        LibCommercial::Limits => Commercial::Limits,
        LibCommercial::No => Commercial::No,
    };
    let mut terms = LicenceTerms::new(&licence.name, commercial);
    terms.url = Some(licence.url.clone());
    terms.conditions = licence.conditions.clone();
    terms.excluded_regions = licence.excluded_regions.clone();
    terms
}

fn logo_permission(permission: library::LogoPermission) -> LogoPermission {
    match permission {
        library::LogoPermission::Granted => LogoPermission::Granted,
        library::LogoPermission::OpenTerms => LogoPermission::OpenTerms,
        library::LogoPermission::NotAsked => LogoPermission::NotAsked,
        library::LogoPermission::Refused => LogoPermission::Refused,
    }
}

#[cfg(test)]
#[path = "facts_tests.rs"]
mod tests;
