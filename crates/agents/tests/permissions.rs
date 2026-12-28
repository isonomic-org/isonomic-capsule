// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's grants as the agents host sees them (capsule issue 88):
//! the harness's grants contract against the real implementation, and
//! restart and purge over the engine's socket. Hermetic: a temporary
//! Capsule, the identity library's in-memory key store, a scripted model.

use std::path::Path;
use std::sync::Arc;

use agents::{deps::EngineLocale, EngineGrants, EngineScopes, Parts, SqliteSessionStore};
use appdb::StandIn;
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use harness_core::access::{GrantAnswer, HeldGrant, Scope};
use harness_core::{AppId, Effect, Remember, ScopeKind, SessionId};
use harness_host::ScriptedModel;
use harness_toolkit::{grants::contract, Grants, Standing};
use identity::permissions::Permissions;
use isonomic_client::{unix_connector, Client, Options};
use isonomic_proto::agents::ForkPoint;
use isonomic_proto::manifest::AgentsAccess;
use isonomic_proto::permissions::{
    FolderAccess, GrantPermission, Grantable, LinkFolder, Revocable,
};
use isonomic_proto::{Capabilities, ErrorCode, Manifest};
use registry::GrantStore;
use supervisor::Stack;
use test_support::bound::within;

const CHAT: &str = "com.isonomic.chat";

fn identity(root: &Path, apps: Option<&Arc<Apps>>) -> identity::IdentityService {
    let person = identity::Person::new(
        root,
        "00000000000000000000000000000000",
        identity::memory_backend(),
        Arc::new(SystemClock),
    );
    let service = identity::IdentityService::new(person);
    match apps {
        Some(apps) => service.with_apps(Arc::clone(apps)),
        None => service,
    }
}

/// The engine's grants on a Capsule of their own, kept until dropped.
struct OnACapsule(EngineGrants, #[allow(dead_code)] tempfile::TempDir);

impl Grants for OnACapsule {
    fn held(&self, app: &AppId, session: &SessionId) -> Vec<HeldGrant> {
        self.0.held(app, session)
    }
    fn check(&self, app: &AppId, s: &SessionId, effect: &Effect, scope: &Scope) -> GrantAnswer {
        self.0.check(app, s, effect, scope)
    }
    fn remember(&self, app: &AppId, s: &SessionId, effect: &Effect, scope: &Scope, how: &Remember) {
        self.0.remember(app, s, effect, scope, how)
    }
    fn forget(&self, sessions: &[SessionId]) {
        self.0.forget(sessions)
    }
}

/// The suite every grants implementation passes, the harness's fake
/// included, against the identity check function over signed grants.
#[test]
fn the_engines_grants_pass_the_contract() {
    contract::run(|standing: Vec<Standing>| {
        let dir = tempfile::tempdir().unwrap();
        let permissions = identity(dir.path(), None).permissions();
        for grant in &standing {
            permissions
                .issue(
                    grant.app.as_str(),
                    &grant.effect,
                    &grant.scope,
                    grant.ask_first,
                )
                .unwrap();
        }
        OnACapsule(EngineGrants(permissions), dir)
    });
}

/// The revoking rule: revoking a grant ends the session approvals that
/// rest on it, and nothing else.
#[test]
fn the_engines_grants_pass_the_revoking_contract() {
    let issue = |g: &OnACapsule, grant: Standing| {
        let permissions = &(g.0).0;
        let app = grant.app.as_str();
        permissions
            .issue(app, &grant.effect, &grant.scope, grant.ask_first)
            .unwrap();
    };
    let make = |standing: Vec<Standing>| {
        let dir = tempfile::tempdir().unwrap();
        let g = OnACapsule(EngineGrants(identity(dir.path(), None).permissions()), dir);
        for grant in standing {
            issue(&g, grant);
        }
        g
    };
    let revoke = |g: &OnACapsule, app: &AppId, scope: &Scope| {
        (g.0).0.revoke_on(app.as_str(), scope).unwrap();
    };
    harness_toolkit::grants::revoking::run(make, issue, revoke);
}

fn chat() -> Manifest {
    Manifest {
        id: CHAT.into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess {
                skills: None,
                kits: vec!["files".into(), "web".into()],
            }),
            ..Default::default()
        },
        schemas: vec![],
    }
}

/// The engine on the Capsule at `root`, as the binary assembles it: the
/// host checks the grants the `permissions` calls issue and end.
async fn engine(root: &Path) -> (Client, Permissions, tokio::task::JoinHandle<()>) {
    engine_with(root, Arc::new(ScriptedModel::default())).await
}

/// [`engine`], answering turns with `model`.
async fn engine_with(
    root: &Path,
    model: Arc<ScriptedModel>,
) -> (Client, Permissions, tokio::task::JoinHandle<()>) {
    let paths = CapsulePaths::new(root);
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::load_or_create(&paths.token_key()).unwrap(),
    ));
    let home = root.with_file_name("home");
    let identity = identity(root, Some(&apps)).with_home(&home);
    let permissions = identity.permissions();
    let parts = Parts {
        store: Arc::new(SqliteSessionStore::open(&paths.registry_db()).unwrap()),
        scopes: Arc::new(EngineScopes::new(Arc::clone(&apps), Arc::new(SystemClock))),
        model,
        locale: EngineLocale {
            zone: "UTC".into(),
            offset_minutes: 0,
            language: "en".into(),
        },
        profile: Profile::Standard,
        engine_tools: false,
        gateway: None,
        connections: None,
        commands: None,
    };
    let grants = Arc::new(EngineGrants(permissions.clone()));
    let host = agents::start_with_grants(parts, Some(grants))
        .await
        .unwrap();
    let services = Services {
        apps,
        blobs: Blobs::open(&paths.blobs_dir(), &paths.registry_db()).unwrap(),
        events: Events::default(),
        sql: Sql::new(Arc::new(StandIn::default())),
        agents: Arc::new(host),
        models: Arc::new(broker::NoModels),
        identity: Arc::new(identity),
        connections: Arc::new(broker::NoConnections),
        account: Arc::new(broker::NoAccount),
        backup: Arc::new(broker::NoBackup),
        wallet: Arc::new(broker::NoWallet),
    };
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(
        Arc::new(Stack::new(None)),
        None,
        hardware,
        Profile::Standard,
    );
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    let server = tokio::spawn(broker::serve(bound, system, Arc::new(services)));
    let connector = unix_connector(paths.window_socket());
    let client = Client::start(
        &tokio::runtime::Handle::current(),
        connector,
        Options::new("test"),
    );
    (client, permissions, server)
}

fn link(folder: &Path) -> GrantPermission {
    GrantPermission {
        app: CHAT.into(),
        grant: Grantable::Folder(LinkFolder {
            path: folder.to_string_lossy().into_owned(),
            access: FolderAccess::ReadWrite,
        }),
        session: None,
        expires_at: None,
    }
}

fn folder(id: &str) -> Scope {
    Scope {
        kind: ScopeKind::Folder,
        id: id.into(),
        label: id.into(),
    }
}

/// A folder revoked over the socket is refused on the host's next check,
/// and still after the engine starts again on the same Capsule.
#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_folder_stays_refused_after_a_restart_over_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let (capsule, home) = (dir.path().join("capsule"), dir.path().join("home"));
    for name in ["Design", "Notes"] {
        std::fs::create_dir_all(home.join(name)).unwrap();
    }
    let (shell, permissions, server) = engine(&capsule).await;
    shell.grant(chat()).await.unwrap();
    let wire = shell.permissions();
    wire.grant(link(&home.join("Design"))).await.unwrap();
    let held = wire.grant(link(&home.join("Notes"))).await.unwrap();
    let (design, notes) = (held.folders[0].id.clone(), held.folders[1].id.clone());
    let grants = EngineGrants(permissions);
    let (app, s1) = (AppId::from(CHAT), SessionId::from("s1"));
    let read = Effect::ReadsPrivateData;
    assert_eq!(
        grants.check(&app, &s1, &read, &folder(&design)),
        GrantAnswer::Allow
    );

    wire.revoke(CHAT, Revocable::Folder(design.clone()))
        .await
        .unwrap();
    let refused = grants.check(&app, &s1, &read, &folder(&design));
    assert!(matches!(refused, GrantAnswer::Deny(_)), "{refused:?}");

    // Stop the engine and start it again on the same Capsule.
    drop(shell);
    server.abort();
    let _ = within("the server to stop", server).await;
    let (shell, permissions, _server) = engine(&capsule).await;
    let grants = EngineGrants(permissions);
    let refused = grants.check(&app, &s1, &read, &folder(&design));
    assert!(matches!(refused, GrantAnswer::Deny(_)), "{refused:?}");
    assert_eq!(
        grants.check(&app, &s1, &read, &folder(&notes)),
        GrantAnswer::Allow
    );
    let held = shell.permissions().list(Some(CHAT)).await.unwrap();
    let ids: Vec<&str> = held.folders.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, [notes.as_str()]);
    let again = shell
        .permissions()
        .revoke(CHAT, Revocable::Folder(design))
        .await;
    match again {
        Err(isonomic_client::ClientError::Engine(e)) => assert_eq!(e.code, ErrorCode::NotFound),
        other => panic!("a revoked folder was revoked again: {other:?}"),
    }
}

/// "Allow for this chat" holds for that session alone, and is gone once
/// the session is purged over the socket.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_approval_is_gone_after_a_purge_over_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let (capsule, home) = (dir.path().join("capsule"), dir.path().join("home"));
    std::fs::create_dir_all(home.join("Design")).unwrap();
    let (shell, permissions, _server) = engine(&capsule).await;
    let chat_client = shell.scoped(shell.grant(chat()).await.unwrap());
    let held = shell
        .permissions()
        .grant(link(&home.join("Design")))
        .await
        .unwrap();
    let design = folder(&held.folders[0].id);
    let grants = EngineGrants(permissions);
    let app = AppId::from(CHAT);
    let write = Effect::ModifiesData;

    let first = chat_client.agents().create("chat").await.unwrap();
    let second = chat_client.agents().create("chat").await.unwrap();
    // As the host does after a person's decision with a verified token.
    grants.remember(&app, &first, &write, &design, &Remember::Session);
    assert_eq!(
        grants.check(&app, &first, &write, &design),
        GrantAnswer::Allow
    );
    // Another session of the same app, as a fork is, asks again.
    assert_eq!(
        grants.check(&app, &second, &write, &design),
        GrantAnswer::Ask
    );
    let listed = chat_client.permissions().list(None).await.unwrap();
    assert_eq!(listed.approvals.len(), 1);
    assert_eq!(listed.approvals[0].session.as_ref(), Some(&first));

    let purged = shell.agents().purge(Some(CHAT)).await.unwrap();
    assert_eq!(purged.sessions, 2);
    assert_eq!(
        grants.check(&app, &first, &write, &design),
        GrantAnswer::Ask
    );
    assert!(grants
        .held(&app, &first)
        .iter()
        .all(|h| h.ask_first || h.effect != write));
    let listed = chat_client.permissions().list(None).await.unwrap();
    assert!(listed.approvals.is_empty());
    // The folder itself stands: purge ends sessions, not the person's grants.
    let read = Effect::ReadsPrivateData;
    assert_eq!(
        grants.check(&app, &first, &read, &design),
        GrantAnswer::Allow
    );
}

/// The turn of the first `turn.end` on `stream`.
async fn turn_end(stream: &mut isonomic_client::SessionStream) -> harness_core::TurnId {
    loop {
        let next = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await;
        let update = next.expect("no update within 10 s").expect("stream ended");
        if let isonomic_client::SessionUpdate::Event(e) = update {
            if let harness_core::Event::TurnEnd(_) = e.event {
                return e.turn.expect("a turn.end names its turn");
            }
        }
    }
}

/// "Allow for this chat" is not carried into a fork: a session forked over
/// the socket after the approval asks again, and the approval still holds
/// in the session it was given in.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_approval_is_absent_in_a_fork_over_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let (capsule, home) = (dir.path().join("capsule"), dir.path().join("home"));
    std::fs::create_dir_all(home.join("Design")).unwrap();
    let model = Arc::new(ScriptedModel::default());
    let (shell, permissions, _server) = engine_with(&capsule, Arc::clone(&model)).await;
    let chat_client = shell.scoped(shell.grant(chat()).await.unwrap());
    let held = shell
        .permissions()
        .grant(link(&home.join("Design")))
        .await
        .unwrap();
    let design = folder(&held.folders[0].id);
    let grants = EngineGrants(permissions);
    let app = AppId::from(CHAT);
    let write = Effect::ModifiesData;

    // One finished turn, so there is a point to fork at.
    let first = chat_client.agents().create("chat").await.unwrap();
    let mut stream = chat_client.agents().subscribe(&first, 0).await.unwrap();
    model.text("Done.");
    chat_client
        .agents()
        .send_text(&first, "Tidy the folder")
        .await
        .unwrap();
    let turn = turn_end(&mut stream).await;
    grants.remember(&app, &first, &write, &design, &Remember::Session);
    assert_eq!(
        grants.check(&app, &first, &write, &design),
        GrantAnswer::Allow
    );

    for at in [
        ForkPoint::AfterTurn(turn.clone()),
        ForkPoint::BeforeTurn(turn),
    ] {
        let fork = chat_client.agents().fork(&first, at, None).await.unwrap();
        assert_ne!(fork, first);
        assert_eq!(grants.check(&app, &fork, &write, &design), GrantAnswer::Ask);
        assert!(grants
            .held(&app, &fork)
            .iter()
            .all(|h| h.ask_first || h.effect != write));
    }
    let listed = chat_client.permissions().list(None).await.unwrap();
    assert_eq!(listed.approvals.len(), 1);
    assert_eq!(listed.approvals[0].session.as_ref(), Some(&first));
    assert_eq!(
        grants.check(&app, &first, &write, &design),
        GrantAnswer::Allow
    );
}
