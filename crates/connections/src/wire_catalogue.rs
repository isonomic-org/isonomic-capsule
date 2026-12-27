// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `connections.catalogue` and the connectors' half of `makers.get`, as
//! the wire says them: the listing ([`crate::listing`]) with each entry's
//! facts, and the makers those facts name.

use isonomic_proto::connections as wire;
use isonomic_proto::makers;

use crate::catalogue::{Address, Auth, Transport};
use crate::facts::{ConnectorFacts, Facts, Logo, Maker, Permission};
use crate::listing::{Availability, Listed};

/// One listed entry as the window reads it.
pub(crate) fn connector(listed: Listed) -> wire::CatalogueConnector {
    let server = wire::Server::Remote {
        url: first_address(&listed.entry.server),
    };
    let availability = match listed.availability {
        Availability::Available => wire::Availability::Available,
        Availability::ComingSoon { reason } => wire::Availability::ComingSoon { reason },
    };
    let mut connector =
        wire::CatalogueConnector::new(listed.entry.key, listed.entry.name, server, availability);
    connector.regions = regions(&listed.entry.server);
    connector.transport = Some(transport(listed.entry.transport).into());
    connector.facts = facts(listed.facts, &listed.entry.auth);
    connector
}

/// How the person signs in, as the entry's auth has it done.
fn sign_in(auth: &Auth) -> &'static str {
    match auth {
        Auth::Register | Auth::MetadataDocument { .. } => "browser",
        Auth::Registered { .. } | Auth::AppNeeded { .. } => "browser-registered-app",
        Auth::Token { .. } => "token",
        Auth::Open => "none",
    }
}

/// Where a person connects it: the address, or the first region's (the
/// rest are in `regions`). A
/// template entry is never listed (`Catalogue::with_facts` refuses its
/// facts); were one, this would be its first variant, parts in braces.
fn first_address(address: &Address) -> String {
    match address {
        Address::Url(url) => url.clone(),
        Address::Regions(regions) => regions[0].url.clone(),
        Address::Template(template) => template.variants[0].clone(),
    }
}

/// Each regional address the person picks from; none for one address.
fn regions(address: &Address) -> Vec<wire::Region> {
    let Address::Regions(regions) = address else {
        return Vec::new();
    };
    regions
        .iter()
        .map(|r| wire::Region {
            name: r.name.clone(),
            url: r.url.clone(),
        })
        .collect()
}

fn transport(transport: Transport) -> &'static str {
    match transport {
        Transport::Http => "http",
        Transport::Sse => "sse",
    }
}

/// The entry's facts, with how it is signed in to from its own auth.
fn facts(facts: ConnectorFacts, auth: &Auth) -> wire::ConnectorFacts {
    wire::ConnectorFacts {
        links: facts
            .links
            .typed()
            .map(|(kind, url)| makers::Link::new(kind, url))
            .collect(),
        maker: Some(facts.maker),
        kind: Some(facts.kind),
        category: Some(facts.category),
        about: Some(facts.about),
        description: Some(facts.description),
        reads: facts.reads,
        changes: facts.changes,
        sign_in: Some(sign_in(auth).into()),
        sign_in_note: facts.sign_in_note,
        plan_needed: facts.plan_needed,
        licence: facts.licence,
        status: facts.status,
        product_logo: facts.product_logo.map(logo),
    }
}

/// A connector maker by id, as `makers.get` answers it.
pub(crate) fn maker(facts: &Facts, id: &str) -> Option<makers::Maker> {
    let found: &Maker = facts.maker(id)?;
    let mut maker = makers::Maker::new(&found.id, &found.name);
    maker.parent = found.parent.clone();
    maker.links = found
        .links
        .website
        .iter()
        .map(|url| makers::Link::new("website", url))
        .collect();
    maker.logo = Some(logo(found.logo.clone()));
    Some(maker)
}

fn logo(logo: Logo) -> makers::MakerLogo {
    makers::MakerLogo {
        permission: match logo.permission {
            Permission::Granted => makers::LogoPermission::Granted,
            Permission::OpenTerms => makers::LogoPermission::OpenTerms,
            Permission::NotAsked => makers::LogoPermission::NotAsked,
            Permission::Refused => makers::LogoPermission::Refused,
        },
        terms: logo.terms,
    }
}
