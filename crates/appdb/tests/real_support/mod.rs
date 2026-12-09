// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A real server started the way the engine starts it, for the ignored
//! suites that need one (`ISONOMIC_TEST_POSTGRES_BIN`, a non-root user).

use std::path::PathBuf;
use std::sync::Arc;

use appdb::PgDatabase;
use capsule_core::{CapsulePaths, Profile, Tier};
use isonomic_proto::manifest::{Schema, SqlAccess};
use isonomic_proto::{Capabilities, Manifest};
use supervisor::{postgres, ChildEnv, Stack};

pub fn app(name: &str, schemas: &[&str], reads: &[&str]) -> Manifest {
    Manifest {
        id: format!("com.isonomic.{name}"),
        name: name.into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            sql: Some(SqlAccess {
                schemas: reads.iter().map(|s| s.to_string()).collect(),
            }),
            ..Default::default()
        },
        schemas: schemas
            .iter()
            .map(|s| Schema {
                name: s.to_string(),
            })
            .collect(),
    }
}

/// A running server; stop it with `stack.shutdown()`.
pub struct Real {
    pub _dir: tempfile::TempDir,
    pub stack: Arc<Stack>,
    pub socket_dir: PathBuf,
}

impl Real {
    pub async fn start() -> Self {
        let bin = std::env::var_os("ISONOMIC_TEST_POSTGRES_BIN").expect("bin dir");
        let bin = PathBuf::from(bin);
        let dir = tempfile::tempdir().unwrap();
        let paths = CapsulePaths::new(dir.path());
        paths.create_dirs().unwrap();
        let layout = postgres::PostgresLayout {
            postgres: bin.join("postgres"),
            initdb: bin.join("initdb"),
            data_dir: paths.service_dir(postgres::NAME),
            socket_dir: paths.service_socket_dir(postgres::NAME),
        };
        let prepared = postgres::prepare(&layout, Profile::Low, ChildEnv::minimal())
            .await
            .unwrap();
        let mut stack = Stack::new(None);
        stack.add(postgres::NAME, Tier::T1, prepared.config);
        let stack = Arc::new(stack);
        stack.start_tier_0_1().await.unwrap();
        Self {
            _dir: dir,
            stack,
            socket_dir: layout.socket_dir,
        }
    }

    /// A connection of the engine's own role to the apps' database, for
    /// what a test does by hand.
    pub async fn superuser(&self) -> tokio_postgres::Client {
        let mut config = tokio_postgres::Config::new();
        config
            .host_path(&self.socket_dir)
            .port(postgres::SOCKET_PORT)
            .user(postgres::SUPERUSER)
            .dbname(appdb::APPS_DATABASE);
        let (client, connection) = config.connect(tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(connection);
        client
    }

    /// The engine's client of the apps' database on this server.
    pub fn database(&self) -> PgDatabase {
        PgDatabase::new(
            self.socket_dir.clone(),
            postgres::SOCKET_PORT,
            postgres::SUPERUSER,
            postgres::DATABASE,
        )
    }
}
