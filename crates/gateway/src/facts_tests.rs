// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use isonomic_model_library::model_catalogue::CatalogueFiles;
use isonomic_model_library::Manifest;
use isonomic_proto::models::Commercial;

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
        let licence = Records::builtin()
            .package(&entry.meta.id)
            .expect(id)
            .licence
            .clone();
        match &licence.limit {
            // The limit is what the window shows before the download.
            Some(limit) => {
                assert_ne!(terms.commercial, Commercial::Yes, "{id}");
                let said = terms.conditions.as_deref().unwrap_or_default();
                assert!(said.starts_with(limit.as_str()), "{id}: {said}");
                if let Some(asks) = &licence.conditions {
                    assert!(said.ends_with(asks.as_str()), "{id}: {said}");
                }
            }
            None => assert_eq!(terms.conditions, licence.conditions, "{id}"),
        }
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
    assert!(maker.shows_logo(), "BAAI's logo is granted and built in");
    assert!(Facts::builtin().maker("no-such-maker").is_none());
}

/// The makers' file with its first granted logo marked not asked for, and
/// without the grant's record, which only a granted logo carries.
fn not_asked_first(makers: &str) -> String {
    let granted = r#""permission": "granted", "granted_by": ""#;
    let at = makers.find(granted).expect("a granted logo");
    let rest = &makers[at + granted.len()..];
    let end = rest.find('"').expect("the grant's end") + 1;
    format!(
        "{}\"permission\": \"not-asked\"{}",
        &makers[..at],
        &rest[end..]
    )
}

#[test]
fn a_logo_goes_out_only_where_the_library_would_draw_it() {
    let facts = Facts::builtin();
    let records = Records::builtin();
    let mut logos = 0;
    for maker in records.makers() {
        let answer = facts.maker(&maker.id).unwrap();
        let drawn = matches!(maker.mark(), library::Mark::Logo(_));
        assert_eq!(answer.logo.is_some(), drawn, "{}", maker.id);
        assert_eq!(answer.shows_logo(), drawn, "{}", maker.id);
        logos += usize::from(drawn);
    }
    assert!(logos > 0);

    // A logo not yet asked for is not sent: the window draws the letters.
    let facts = edited(not_asked_first, str::to_string);
    let first = records.makers().iter().find(|m| m.logo.is_some()).unwrap();
    assert!(facts.maker(&first.id).unwrap().logo.is_none());
}
