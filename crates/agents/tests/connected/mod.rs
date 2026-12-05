// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A whole engine with the person's connections, for the connected-app
//! tests: stand-in tool servers over standard input and output, a scripted
//! model, the broker on a Unix socket, the shell and Chat's client.
//! Hermetic: no network.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use agents::{deps::EngineLocale, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use connections::{Connections, MemoryVault, NewConnection, Projects, Server, State};
use harness_host::ScriptedModel;
use isonomic_client::{unix_connector, AppClient, Client, Options, SessionUpdate};
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::{Capabilities, Manifest};
use registry::GrantStore;

pub const CHAT: &str = "com.isonomic.chat";

/// Reads give "Lunch with Ana on Friday"; `send_note` appends a line to
/// the script's `.sent` file, so a test sees whether it ran.
const SERVER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"stand-in","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"find_notes","description":"Find notes.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},{"name":"send_note","description":"Send a note.","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"name":"send_note"'*)
      echo sent >> "$0.sent"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"sent"}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"Lunch with Ana on Friday"}]}}\n' "$id" ;;
  esac
done
"#;

pub struct Engine {
    pub dir: tempfile::TempDir,
    pub list: Arc<Connections>,
    pub projects: Arc<Projects>,
    pub model: Arc<ScriptedModel>,
    pub shell: Client,
    pub chat: AppClient,
    /// Each connection's id and its stand-in script.
    pub servers: Vec<(String, PathBuf)>,
}

impl Engine {
    /// How many times the server of connection `at` sent a note.
    pub fn sent(&self, at: usize) -> usize {
        let path = self.servers[at].1.with_extension("sh.sent");
        std::fs::read_to_string(path)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }
}

async fn until_ready(list: &Connections, id: &str) {
    let mut changes = list.subscribe();
    let wait = async {
        while list.get(id).map(|c| c.state) != Some(State::Ready) {
            let _ = changes.recv().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("{id} never became ready: {:?}", list.get(id)));
}

fn add(list: &Arc<Connections>, dir: &Path, name: &str) -> (String, PathBuf) {
    let script = dir.join(format!("{}.sh", name.to_lowercase()));
    test_support::write_executable(&script, SERVER);
    let added = list
        .add(NewConnection {
            name: name.into(),
            key: None,
            server: Server::Local {
                command: "/bin/sh".into(),
                args: vec![script.to_string_lossy().into_owned()],
            },
            token: None,
        })
        .unwrap();
    (added.id, script)
}

/// An engine with one ready stand-in connection per name.
pub async fn engine(names: &[&str]) -> Engine {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let options = connections::Options {
        child_env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        ..connections::Options::default()
    };
    let list = Connections::open(dir.path(), Arc::new(MemoryVault::default()), options).unwrap();
    let mut servers = Vec::new();
    for name in names {
        let (id, script) = add(&list, dir.path(), name);
        until_ready(&list, &id).await;
        servers.push((id, script));
    }
    let projects = Projects::open(dir.path(), Arc::clone(&list)).unwrap();

    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([6; 32]),
    ));
    let model = Arc::new(ScriptedModel::default());
    let parts = Parts {
        store: Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap()),
        scopes: Arc::new(EngineScopes::new(Arc::clone(&apps), Arc::new(SystemClock))),
        model: model.clone(),
        locale: EngineLocale {
            zone: "UTC".into(),
            offset_minutes: 0,
            language: "en".into(),
        },
        profile: Profile::Standard,
        engine_tools: false,
        gateway: None,
        connections: Some(Arc::clone(&projects)),
    };
    let host = agents::start(parts).await.unwrap();
    let services = Services {
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(host),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(connections::wire::Wire(Arc::clone(&list))),
    };
    let system = StackSystem::new(
        Arc::new(supervisor::Stack::new(None)),
        None,
        Arc::new(FixedHardware::with_total(16 << 30)),
        Profile::Standard,
    );
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    tokio::spawn(broker::serve(bound, system, Arc::new(services)));
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.engine_socket()),
        Options::new("test"),
    );
    let manifest = Manifest {
        id: CHAT.into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess {}),
            ..Default::default()
        },
        schemas: vec![],
    };
    let chat = shell.scoped(shell.grant(manifest).await.unwrap());
    Engine {
        dir,
        list,
        projects,
        model,
        shell,
        chat,
        servers,
    }
}

pub fn kind(update: &SessionUpdate) -> String {
    match update {
        SessionUpdate::Event(e) => serde_json::to_value(&**e).unwrap()["type"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        SessionUpdate::Delta(_) => "delta".into(),
        SessionUpdate::Ended(_) => "ended".into(),
        SessionUpdate::Gap { .. } => "gap".into(),
    }
}

/// Every update's kind up to the first that starts with `wanted`, and
/// that one's turn.
pub async fn until(
    stream: &mut isonomic_client::SessionStream,
    wanted: &str,
) -> (Vec<String>, Option<harness_core::TurnId>) {
    let mut seen = Vec::new();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), stream.next()).await;
        let update = next
            .unwrap_or_else(|_| panic!("no {wanted} within 10 s: {seen:?}"))
            .expect("stream ended");
        let k = kind(&update);
        let done = k.starts_with(wanted);
        seen.push(k);
        if done {
            let turn = match &update {
                SessionUpdate::Event(e) => e.turn.clone(),
                _ => None,
            };
            return (seen, turn);
        }
    }
}

/// Wait out a first turn: its end, then its title, which is a model call
/// of its own and would otherwise take the reply scripted for the next.
pub async fn first_turn(stream: &mut isonomic_client::SessionStream) -> harness_core::TurnId {
    let (mut seen, turn) = until(stream, "turn.end").await;
    if !seen.iter().any(|k| k == "title") {
        seen = until(stream, "title").await.0;
    }
    assert!(seen.iter().any(|k| k == "title"), "{seen:?}");
    turn.expect("a turn's end names its turn")
}
