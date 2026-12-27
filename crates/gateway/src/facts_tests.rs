// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use isonomic_model_library::model_catalogue::CatalogueFiles;
use isonomic_model_library::Manifest;
use isonomic_proto::models::{Commercial, LogoPermission};

use super::*;

/// The built-in records with `edit` applied to their makers and licences.
fn edited(makers: impl Fn(&str) -> String, licences: impl Fn(&str) -> String) -> Facts {
    let builtin = CatalogueFiles::builtin();
    let (makers, licences) = (makers(builtin.makers), licences(builtin.licences));
    let files = CatalogueFiles {
        makers: &makers,
        licences: &licences,
        ..builtin
    };
    Facts::from_records(Records::from_files(files).unwrap())
}

#[test]
fn every_built_in_model_has_its_kind_jobs_maker_links_and_licence() {
    let facts = Facts::builtin();
    let manifest = Manifest::builtin();
    let mut kinds = std::collections::BTreeSet::new();
    for entry in manifest.entries() {
        let id = entry.meta.id.as_str();
        let of = facts.of(entry);
        kinds.insert(of.kind.clone().expect(id));
        let jobs: Vec<_> = entry.meta.capabilities.iter().map(|c| c.as_str()).collect();
        assert_eq!(of.jobs, jobs, "{id}");
        let maker = facts.maker(of.maker.as_deref().expect(id)).expect(id);
        assert!(!maker.name.is_empty(), "{id}");
        if let Some(parent) = &maker.parent {
            assert!(facts.maker(parent).is_some(), "{id}: parent {parent}");
        }
        assert_eq!(of.links[0].link_type, "model_card", "{id}");
        let terms = of.licence_terms.expect(id);
        assert_eq!(terms.name, entry.meta.license.name, "{id}");
        assert!(terms.url.is_some(), "{id}");
        assert_eq!(
            terms.commercial,
            Commercial::Yes,
            "{id}: only free licences are built in"
        );
    }
    // The kinds an app sees are the library's own: those with a model
    // whose engine runs here.
    let expected: std::collections::BTreeSet<_> = Records::builtin()
        .kinds()
        .into_iter()
        .filter_map(kind_word)
        .collect();
    assert_eq!(kinds, expected);
}

#[test]
fn an_entry_that_is_not_the_built_in_package_has_no_facts() {
    let facts = Facts::builtin();
    let mut entry = Manifest::builtin().default_chat().clone();
    assert!(facts.of(&entry).maker.is_some());
    entry.meta.size_bytes += 1;
    assert_eq!(facts.of(&entry), ModelFacts::default());

    let none = Facts::none();
    let entry = Manifest::builtin().default_chat().clone();
    assert_eq!(none.of(&entry), ModelFacts::default());
    assert!(none.maker("qwen").is_none());
}

#[test]
fn a_maker_answers_its_links_as_the_wire_names_them() {
    let maker = Facts::builtin().maker("baai").unwrap();
    assert_eq!(maker.name, "BAAI");
    let links: Vec<_> = maker
        .links
        .iter()
        .map(|l| (l.link_type.as_str(), l.url.as_str()))
        .collect();
    assert_eq!(
        links,
        [
            ("code", "https://github.com/FlagOpen"),
            ("hub", "https://huggingface.co/BAAI")
        ]
    );
    assert!(maker.logo.is_none(), "no maker has a logo yet");
    assert!(!maker.shows_logo(), "the window draws a letter");
    assert!(Facts::builtin().maker("no-such-maker").is_none());
}

#[test]
fn a_logo_carries_its_permission_and_terms() {
    let facts = edited(
        |makers| {
            makers.replacen(
                r#""name": "BAAI","#,
                r#""name": "BAAI", "logo": {"file": "baai.svg", "permission": "not-asked", "terms": "https://baai.example/brand"},"#,
                1,
            )
        },
        str::to_string,
    );
    let logo = facts.maker("baai").unwrap().logo.unwrap();
    assert_eq!(logo.permission, LogoPermission::NotAsked);
    assert_eq!(logo.terms.as_deref(), Some("https://baai.example/brand"));
}

/// The engine keeps no licence check of its own: the library refuses a
/// record whose licence sets limits, so no such model is offered or
/// downloaded. This holds the library to it.
#[test]
fn the_library_refuses_a_licence_with_limits() {
    let builtin = CatalogueFiles::builtin();
    let licences =
        builtin
            .licences
            .replacen(r#""commercial": "yes""#, r#""commercial": "limits""#, 1);
    let files = CatalogueFiles {
        licences: &licences,
        ..builtin
    };
    assert!(Records::from_files(files).is_err());
}
