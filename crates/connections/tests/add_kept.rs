// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection whose list cannot be saved leaves no token behind in the
//! vault. Hermetic: a temporary folder and an in-memory vault.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use connections::catalogue::Catalogue;
use connections::{Connections, NewConnection, Options, Server};
use vault::Vault;

#[derive(Default)]
struct Kept(Mutex<HashMap<String, Vec<u8>>>);

impl Vault for Kept {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
        self.0.lock().unwrap().insert(name.into(), value.to_vec());
        Ok(())
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_whose_list_cannot_be_saved_keeps_no_token() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(Kept::default());
    let options = Options {
        catalogue: Catalogue::empty(),
        ..Options::default()
    };
    let list =
        Connections::open(dir.path(), Arc::clone(&vault) as Arc<dyn Vault>, options).unwrap();
    // A folder with something in it cannot be replaced by the list.
    let file = dir.path().join("connections.json");
    std::fs::create_dir(&file).unwrap();
    std::fs::write(file.join("kept"), b"kept").unwrap();
    let refused = list.add(NewConnection {
        name: "Notes".into(),
        key: None,
        server: Server::Remote {
            url: "https://tools.example/mcp".into(),
        },
        token: Some("secret-token".into()),
    });
    assert!(refused.is_err());
    assert!(list.list().is_empty(), "no connection was added");
    assert!(vault.0.lock().unwrap().is_empty(), "no token was left");
}
