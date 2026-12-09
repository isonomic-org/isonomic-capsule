// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where each app's schemas live: the database that holds them and the
//! role that owns them.
//!
//! The placement is fed from the engine's own records, each approved app's
//! manifest, and from every app set up in the database since the engine
//! started. Every app is placed in [`APPS_DATABASE`] for now.
//!
//! A schema is *set up* once its owner's setup has made it in the
//! database during this run: the window's statements there run as that
//! owner without asking the database who owns it. A schema only placed
//! from the records, not yet set up, is looked up as before, and so is
//! any schema no app is placed in.

use std::collections::{HashMap, HashSet};

use isonomic_proto::Manifest;

use crate::pg::APPS_DATABASE;
use crate::roles::{role_name, SHELL_ROLE};
use crate::Written;

/// Where one schema lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The app whose manifest declares the schema.
    pub app: String,
    /// The app's role, which owns the schema.
    pub role: String,
    /// The database that holds it.
    pub database: String,
}

/// Every placed schema, by name. Schema names are one namespace across
/// the apps, so a name is enough to find its place.
#[derive(Debug, Default)]
pub struct Placement {
    schemas: HashMap<String, Place>,
    /// Each placed app's database, schemas or none.
    apps: HashMap<String, String>,
    /// Each placed app, by its role.
    roles: HashMap<String, String>,
    /// The schemas each placed app lists for reading, as its manifest
    /// stands now.
    reads: HashMap<String, Vec<String>>,
    /// Schemas whose owner set them up in the database during this run.
    set_up: HashSet<String>,
}

impl Placement {
    pub fn new() -> Self {
        Self::default()
    }

    /// The placement the engine's records give: each approved app's
    /// schemas, as its manifest declares them.
    pub fn from_manifests<'a>(manifests: impl IntoIterator<Item = &'a Manifest>) -> Self {
        let mut placement = Self::new();
        for manifest in manifests {
            placement.place(manifest);
        }
        placement
    }

    /// The database an app's schemas live in, placed or not.
    pub fn database_for(&self, app: &str) -> String {
        self.apps
            .get(app)
            .cloned()
            .unwrap_or_else(|| APPS_DATABASE.to_string())
    }

    /// Place an app's schemas as its manifest declares them. A schema
    /// already placed for another app keeps that place: only the
    /// database's setup can say it changed hands ([`Placement::set_up`]).
    /// A schema the app no longer declares stays placed: its role still
    /// owns it in the database.
    pub fn place(&mut self, manifest: &Manifest) {
        let database = self.app(manifest);
        for schema in &manifest.schemas {
            self.schemas
                .entry(schema.name.clone())
                .or_insert_with(|| Place {
                    app: manifest.id.clone(),
                    role: role_name(&manifest.id),
                    database: database.clone(),
                });
        }
    }

    /// The app is placed: its database, kept if it had one.
    fn app(&mut self, manifest: &Manifest) -> String {
        let database = self.database_for(&manifest.id);
        self.apps.insert(manifest.id.clone(), database.clone());
        let reads = manifest
            .capabilities
            .sql
            .iter()
            .flat_map(|sql| &sql.schemas);
        self.reads
            .insert(manifest.id.clone(), reads.cloned().collect());
        self.roles
            .insert(role_name(&manifest.id), manifest.id.clone());
        database
    }

    /// The app's setup made each of its declared schemas in the database,
    /// owned by its role.
    pub(crate) fn set_up(&mut self, manifest: &Manifest) {
        let database = self.app(manifest);
        for schema in &manifest.schemas {
            let place = Place {
                app: manifest.id.clone(),
                role: role_name(&manifest.id),
                database: database.clone(),
            };
            self.schemas.insert(schema.name.clone(), place);
            self.set_up.insert(schema.name.clone());
        }
    }

    /// Where `schema` is placed, set up yet or not.
    pub fn of(&self, schema: &str) -> Option<&Place> {
        self.schemas.get(schema)
    }

    /// Who owns `schema` in the database, when its owner set it up during
    /// this run; `None` means it has to be looked up.
    pub fn owner(&self, schema: &str) -> Option<&Place> {
        self.set_up
            .contains(schema)
            .then(|| self.schemas.get(schema))
            .flatten()
    }

    /// The schemas placed for `app`, by name.
    pub fn schemas_of(&self, app: &str) -> Vec<String> {
        let mut found: Vec<String> = self
            .schemas
            .iter()
            .filter(|(_, place)| place.app == app)
            .map(|(name, _)| name.clone())
            .collect();
        found.sort();
        found
    }

    /// The placed app whose role is `role`.
    pub fn app_of_role(&self, role: &str) -> Option<&str> {
        self.roles.get(role).map(String::as_str)
    }

    /// Every schema whose contents may follow from `written`: those, the
    /// schemas of each placed app that lists any of them for reading (a
    /// view it made over them reads them), and so on, until no more come.
    pub fn read_through(&self, written: Vec<String>) -> Vec<String> {
        let mut all = written;
        loop {
            let more: Vec<String> = self
                .reads
                .iter()
                .filter(|(_, reads)| reads.iter().any(|r| all.contains(r)))
                .flat_map(|(app, _)| self.schemas_of(app))
                .filter(|schema| !all.contains(schema))
                .collect();
            if more.is_empty() {
                break;
            }
            all.extend(more);
            all.sort();
            all.dedup();
        }
        all.sort();
        all
    }

    /// What a write by `role` may have changed: the schemas placed for its
    /// app, and `changed`, the other schemas it changed rows in through
    /// rights another app granted it; then the schemas of every app that
    /// reads any of those, through views it made over them, and so on.
    ///
    /// An app reads a schema when its manifest lists it, and also when it
    /// holds `USAGE` on it (`usage`, each schema with a role that holds it,
    /// `None` for everyone), as a right granted at run time. Anything, when
    /// everyone may read a schema written, when a role that may read one is
    /// no placed app's (the window's own aside, whose live queries every
    /// write concerns), or is the role of an app with no schema of its own
    /// to count; and when `role` is the window's own or one no app is
    /// placed with.
    pub fn written_by(
        &self,
        role: &str,
        changed: Vec<String>,
        usage: &[(String, Option<String>)],
    ) -> Written {
        let Some(app) = self.app_of_role(role) else {
            return Written::Any;
        };
        let mut schemas = self.schemas_of(app);
        schemas.extend(changed);
        schemas.sort();
        schemas.dedup();
        loop {
            // A view another app made over them changes too, and one over that.
            schemas = self.read_through(schemas);
            let mut more = Vec::new();
            for (schema, reader) in usage {
                if !schemas.contains(schema) {
                    continue;
                }
                let Some(reader) = reader else {
                    return Written::Any;
                };
                if reader == role || reader == SHELL_ROLE {
                    continue;
                }
                let theirs = match self.app_of_role(reader) {
                    Some(reader) => self.schemas_of(reader),
                    None => return Written::Any,
                };
                if theirs.is_empty() {
                    return Written::Any;
                }
                more.extend(theirs.into_iter().filter(|s| !schemas.contains(s)));
            }
            if more.is_empty() {
                break;
            }
            schemas.extend(more);
            schemas.sort();
            schemas.dedup();
        }
        Written::App {
            app: app.to_string(),
            schemas: schemas.into(),
        }
    }

    /// The app is gone from the database: its schemas are no longer
    /// placed. Returns the schemas it had.
    pub fn remove(&mut self, app: &str) -> Vec<String> {
        let schemas = self.schemas_of(app);
        for schema in &schemas {
            self.schemas.remove(schema);
            self.set_up.remove(schema);
        }
        self.apps.remove(app);
        self.roles.remove(&role_name(app));
        self.reads.remove(app);
        schemas
    }
}

#[cfg(test)]
mod tests {
    use isonomic_proto::manifest::Schema;

    use super::*;

    fn app(name: &str, schemas: &[&str]) -> Manifest {
        Manifest {
            id: format!("com.isonomic.{name}"),
            name: name.into(),
            version: "0.1.0".into(),
            icon: "sparkle".into(),
            capabilities: Default::default(),
            schemas: schemas
                .iter()
                .map(|s| Schema {
                    name: s.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn every_app_is_placed_in_the_apps_database() {
        let notes = app("notes", &["notes", "drafts"]);
        let placement = Placement::from_manifests([&notes]);
        let place = placement.of("notes").unwrap();
        assert_eq!(place.database, APPS_DATABASE);
        assert_eq!(place.role, role_name(&notes.id));
        assert_eq!(placement.schemas_of(&notes.id), ["drafts", "notes"]);
        assert_eq!(placement.database_for("com.isonomic.other"), APPS_DATABASE);
        assert_eq!(
            placement.app_of_role(&role_name(&notes.id)),
            Some(notes.id.as_str())
        );
    }

    #[test]
    fn only_a_setup_makes_an_owner_known() {
        let notes = app("notes", &["notes"]);
        let mut placement = Placement::from_manifests([&notes]);
        assert!(placement.owner("notes").is_none());
        placement.set_up(&notes);
        assert_eq!(placement.owner("notes").unwrap().app, notes.id);
    }

    #[test]
    fn a_placed_schema_keeps_its_app_until_a_setup_says_otherwise() {
        let (first, second) = (app("first", &["shared"]), app("second", &["shared"]));
        let mut placement = Placement::from_manifests([&first, &second]);
        assert_eq!(placement.of("shared").unwrap().app, first.id);
        placement.set_up(&second);
        assert_eq!(placement.owner("shared").unwrap().app, second.id);
    }

    #[test]
    fn a_write_reaches_every_schema_that_reads_through_to_it() {
        let source = app("source", &["source"]);
        let mut middle = app("middle", &["middle"]);
        let mut reader = app("reader", &["reader"]);
        let other = app("other", &["other"]);
        let reads = |schemas: &[&str]| {
            Some(isonomic_proto::manifest::SqlAccess {
                schemas: schemas.iter().map(|s| s.to_string()).collect(),
            })
        };
        middle.capabilities.sql = reads(&["source"]);
        reader.capabilities.sql = reads(&["middle"]);
        let placement = Placement::from_manifests([&source, &middle, &reader, &other]);
        let through = placement.read_through(vec!["source".into()]);
        assert_eq!(through, ["middle", "reader", "source"]);
        assert_eq!(placement.read_through(vec!["other".into()]), ["other"]);
    }

    #[test]
    fn a_write_reaches_every_app_granted_usage_on_a_schema_it_wrote() {
        let source = app("source", &["source"]);
        let grantee = app("grantee", &["grantee"]);
        let mut reader = app("reader", &["reader"]);
        let empty = app("empty", &[]);
        reader.capabilities.sql = Some(isonomic_proto::manifest::SqlAccess {
            schemas: vec!["grantee".into()],
        });
        let placement = Placement::from_manifests([&source, &grantee, &reader, &empty]);
        let role = role_name(&source.id);
        let granted = |schema: &str, to: Option<&Manifest>| {
            (schema.to_string(), to.map(|m| role_name(&m.id)))
        };
        let scoped = |usage: &[(String, Option<String>)]| match placement.written_by(
            &role,
            Vec::new(),
            usage,
        ) {
            Written::App { schemas, .. } => Some(schemas.to_vec()),
            Written::Any => None,
        };
        assert_eq!(scoped(&[]).unwrap(), ["source"]);
        // Granted on a schema written: the grantee's schemas, then their
        // readers' through the manifest.
        let usage = [granted("source", Some(&grantee))];
        assert_eq!(scoped(&usage).unwrap(), ["grantee", "reader", "source"]);
        // On one reached only through that: followed too.
        let usage = [granted("reader", Some(&empty)), granted("grantee", None)];
        assert_eq!(scoped(&usage[..1]).unwrap(), ["source"], "not reached");
        let usage = [usage[0].clone(), granted("source", Some(&grantee))];
        assert_eq!(scoped(&usage), None, "a reader with no schema to count");
        // Everyone, a role no app is placed with, or the window's own.
        assert_eq!(scoped(&[granted("source", None)]), None);
        let stranger = ("source".to_string(), Some("stranger".to_string()));
        assert_eq!(scoped(&[stranger]), None);
        let window = ("source".to_string(), Some(SHELL_ROLE.to_string()));
        assert_eq!(scoped(&[window]).unwrap(), ["source"]);
        assert_eq!(
            placement.written_by("stranger", Vec::new(), &[]),
            Written::Any
        );
    }

    #[test]
    fn a_removed_app_leaves_nothing_placed() {
        let notes = app("notes", &["notes"]);
        let mut placement = Placement::from_manifests([&notes]);
        placement.set_up(&notes);
        assert_eq!(placement.remove(&notes.id), ["notes"]);
        assert!(placement.of("notes").is_none() && placement.owner("notes").is_none());
        assert!(placement.app_of_role(&role_name(&notes.id)).is_none());
        assert!(placement.remove(&notes.id).is_empty());
    }
}
