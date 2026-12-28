// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `run_command` in a turn, end to end: with sandboxed commands in the
//! host's parts, a session whose preset allows the tool is offered it, the
//! model (scripted) calls it, and the call waits for the person's approval.
//! Nothing is spawned until they allow it; once they do, the sandbox is
//! asked exactly once. The built-in chat preset does not list the tool, so
//! a chat session is not offered it. Purging the app's sessions removes
//! their workspaces; sessions that cannot be read are not purged.
//! Hermetic: the sandbox is a stand-in that counts spawns and runs nothing,
//! and every wait is for the next event, with no timer.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use agents::{deps::EngineLocale, AgentCommands, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use harness_host::ScriptedModel;
use isonomic_client::{unix_connector, Client, Options, SessionUpdate};
use isonomic_proto::agents::DecisionInput;
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::{Capabilities, Manifest};
use registry::GrantStore;
use sandbox_link::{Command, Policy, Running, Sandbox, SandboxError};

/// A sandbox that holds a command, as the engine requires, and counts the
/// spawns it is asked for. It runs nothing.
#[derive(Default)]
struct Counting {
    spawns: AtomicUsize,
}

impl Sandbox for Counting {
    fn name(&self) -> &'static str {
        "counting"
    }

    fn spawn(&self, _: &Command, _: &Policy) -> Result<Box<dyn Running>, SandboxError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(SandboxError::Unavailable("a stand-in runs nothing".into()))
    }

    fn confines_signals(&self) -> bool {
        true
    }

    fn holds_the_group(&self) -> bool {
        true
    }
}

/// A preset an app stores that allows `run_command`.
const RUNNER: &str = r#"id = "runner"
version = 1
name = "Runner"
class = "interactive"

[persona]
prompt = "Be brief."

[model]
id = "local:default"
max_output_tokens = 256
reasoning = "off"

[tools]
allow = ["run_command"]

[limits]
tokens = 20000
steps = 8
wall_ms = 60000
"#;

fn kind(update: &SessionUpdate) -> String {
    match update {
        SessionUpdate::Event(e) => serde_json::to_value(&**e).unwrap()["type"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        SessionUpdate::Delta(_) => "delta".into(),
        SessionUpdate::Ended(_) => "ended".into(),
        SessionUpdate::Gap { .. } => "gap".into(),
        _ => "other".into(),
    }
}

async fn until(stream: &mut isonomic_client::SessionStream, wanted: &str) -> Vec<String> {
    let mut seen = Vec::new();
    loop {
        let update = stream
            .next()
            .await
            .unwrap_or_else(|| panic!("the stream ended before {wanted}: {seen:?}"));
        let k = kind(&update);
        let done = k.starts_with(wanted);
        seen.push(k);
        if done {
            return seen;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_waits_for_the_person_and_spawns_only_once_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let paths = CapsulePaths::new(dir.path());
    let backend = Arc::new(Counting::default());
    let workspaces = paths.agent_workspaces_dir();
    // One left by a session purged while no engine ran: removed at start.
    std::fs::create_dir_all(workspaces.join("ses_gone/tmp")).unwrap();
    let commands = AgentCommands::contained(backend.clone(), workspaces.clone()).unwrap();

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
        commands: Some(commands),
        gateway: None,
        connections: None,
    };
    let host = agents::start(parts).await.unwrap();
    assert!(!workspaces.join("ses_gone").exists());
    let services = Services {
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(appdb::StandIn::default())),
        agents: Arc::new(host),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(broker::identity::NoIdentity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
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
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    let manifest = Manifest {
        id: "com.isonomic.chat".into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess::default()),
            ..Default::default()
        },
        schemas: vec![],
    };
    let chat = shell.scoped(shell.grant(manifest).await.unwrap());

    // The program exists and is never run: the stand-in spawns nothing.
    let program = std::env::current_exe().unwrap();
    let run = serde_json::json!({"program": program, "args": ["--list"]});
    model.calls(&[("run_command", &run.to_string())]);
    model.text("It did not run.");
    let runner = chat.agents().put_preset(RUNNER).await.unwrap();
    let session = chat.agents().create(&runner.id.to_string()).await.unwrap();
    let mut stream = chat.agents().subscribe(&session, 0).await.unwrap();
    chat.agents()
        .send_text(&session, "List the tests.")
        .await
        .unwrap();
    let seen = until(&mut stream, "approval").await;
    assert!(seen.iter().any(|k| k.starts_with("approval")), "{seen:?}");

    // The tool was offered, and its call is what waits for the person.
    let requests = model.requests.lock().unwrap().clone();
    let offered: Vec<_> = requests[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(offered.contains(&"run_command"), "{offered:?}");
    let pending = chat.agents().approvals(None).await.unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    let request = &pending[0].request;
    let asked = serde_json::to_value(request).unwrap();
    assert_eq!(asked["rule"], "executes_code", "{asked}");
    assert_eq!(backend.spawns.load(Ordering::SeqCst), 0, "it ran unasked");

    // The person allows it: only now is the sandbox asked, once.
    let token = shell
        .agents()
        .user_action(&session, &request.approval, Some("com.isonomic.chat"))
        .await
        .unwrap();
    chat.agents()
        .decide(
            &session,
            &request.approval,
            DecisionInput::Allow,
            Some(&token),
        )
        .await
        .unwrap();
    until(&mut stream, "turn.end").await;
    assert_eq!(backend.spawns.load(Ordering::SeqCst), 1);
    let requests = model.requests.lock().unwrap().clone();
    let result = serde_json::to_string(&requests[1].messages).unwrap();
    assert!(result.contains("a stand-in runs nothing"), "{result}");

    // The built-in chat preset does not list the tool: not offered there.
    let plain = chat.agents().create("chat").await.unwrap();
    let mut stream = chat.agents().subscribe(&plain, 0).await.unwrap();
    chat.agents().send_text(&plain, "Hi.").await.unwrap();
    until(&mut stream, "turn.end").await;
    let requests = model.requests.lock().unwrap().clone();
    let chat_turn = requests
        .iter()
        .find(|r| serde_json::to_string(&r.messages).unwrap().contains("Hi."))
        .unwrap();
    let offered: Vec<_> = chat_turn.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(!offered.contains(&"run_command"), "{offered:?}");

    // The workspace was made for the call; purging the app's sessions
    // takes it with them.
    let workspace = workspaces.join(session.as_str());
    assert!(workspace.join("tmp").is_dir());
    shell
        .agents()
        .purge(Some("com.isonomic.chat"))
        .await
        .unwrap();
    assert!(!workspace.exists());

    // Sessions that cannot be read are not purged: nothing would say which
    // workspaces go with them.
    let conn = rusqlite::Connection::open(paths.registry_db()).unwrap();
    conn.execute_batch("ALTER TABLE sessions RENAME TO sessions_away")
        .unwrap();
    let refused = shell.agents().purge(Some("com.isonomic.chat")).await;
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("could not be read"), "{refused}");
}
