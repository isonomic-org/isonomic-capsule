// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! "Allow once" through `approvals.decide`: a kit call under an "ask
//! first" grant waits for the person; their allow, with a verified
//! user-action token, becomes a signed approval of that one call, which
//! the engine's permissions take when the call acts. A decision the host
//! refuses leaves none. Hermetic: the host's manual spawner and clock, a
//! scripted model, files in memory, a temporary Capsule.

use std::sync::Arc;

use agents::{EngineAgents, EngineGrants, EngineScopes};
use broker::agents::AgentsAnswer;
use broker::{Agents, Apps, TokenKey};
use capsule_core::ManualClock;
use harness_core::access::{GrantAnswer, Scope};
use harness_core::{AppId, Block, Effect, PresetId, Remember, ScopeKind, SessionId};
use harness_host::user_actions::Target;
use harness_host::{
    memory_config, AppKind, Caller, CreateOptions, Deps, FixedLocale, Host, InProcessExecutor,
    Input, MemoryBlobs, MemoryClients, MemorySpawner, PendingApproval, ScriptedModel,
};
use harness_log::MemoryStore;
use harness_toolkit::files::MemoryFs;
use identity::permissions::Permissions;
use isonomic_proto::agents::{DecideApproval, DecisionInput};
use isonomic_proto::{Call, Capabilities, Manifest};
use registry::GrantStore;

const CHAT: &str = "com.isonomic.chat";
const WRITE: Effect = Effect::ModifiesData;

fn design() -> Scope {
    Scope {
        kind: ScopeKind::Folder,
        id: "f1".into(),
        label: "Design".into(),
    }
}

fn manifest() -> Manifest {
    Manifest {
        id: CHAT.into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities::default(),
        schemas: vec![],
    }
}

struct World {
    _dir: tempfile::TempDir,
    host: Host,
    agents: EngineAgents,
    scopes: Arc<EngineScopes>,
    spawner: Arc<MemorySpawner>,
    model: Arc<ScriptedModel>,
    permissions: Permissions,
    chat: Caller,
    session: SessionId,
}

impl World {
    fn block_on<T>(&self, fut: impl std::future::Future<Output = T>) -> T {
        let out = self.spawner.block_on(fut);
        self.spawner.run();
        out
    }

    /// The model writes in Design; the call waits for the person.
    fn write(&self, name: &str) -> PendingApproval {
        let input = format!("{{\"path\":\"Design/{name}\",\"text\":\"x\"}}");
        self.model.calls(&[("write_file", input.as_str())]);
        let say = Input {
            user_action: None,
            content: vec![Block::text("Write.")],
            client_ref: None,
        };
        self.block_on(self.host.send(&self.chat, &self.session, say))
            .unwrap();
        let pending = self.block_on(self.host.list_approvals(&self.chat)).unwrap();
        assert_eq!(pending.len(), 1, "{pending:?}");
        pending.into_iter().next().unwrap()
    }

    fn decide(&self, pending: &PendingApproval, token: Option<String>) -> bool {
        self.decide_for(pending, token, None)
    }

    fn decide_for(
        &self,
        pending: &PendingApproval,
        token: Option<String>,
        remember: Option<Remember>,
    ) -> bool {
        let call = Call::ApprovalsDecide(DecideApproval {
            session: self.session.clone(),
            approval: pending.request.approval.clone(),
            decision: DecisionInput::Allow,
            user_action: token.map(isonomic_proto::agents::UserActionToken::new),
            remember,
        });
        let m = manifest();
        let answer = self.block_on(self.agents.answer(Some(&m), call));
        matches!(answer, Ok(AgentsAnswer::Reply(_)))
    }

    fn held(&self, pending: &PendingApproval) -> bool {
        let call = pending.request.call.clone().expect("a kit call");
        self.permissions.holds_once(&self.session, &call)
    }

    fn token(&self, pending: &PendingApproval) -> String {
        let approval = &pending.request.approval;
        self.scopes
            .mint(
                &self.chat,
                &self.session,
                Target::Approval(approval.clone()),
            )
            .unwrap()
            .0
    }

    fn act(&self, pending: &PendingApproval) -> GrantAnswer {
        let call = pending.request.call.clone().expect("a kit call");
        let scope = pending.request.scope.clone().expect("a kit scope");
        let app = AppId::from(CHAT);
        self.permissions
            .act(&app, &self.session, &WRITE, &scope, &call)
    }
}

/// Chat may write in Design, asking first.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(1_800_000_000));
    let key = "dddddddddddddddddddddddddddddddd";
    let person = identity::Person::new(dir.path(), key, identity::memory_backend(), clock.clone());
    let permissions = identity::IdentityService::new(person).permissions();
    permissions.issue(CHAT, &WRITE, &design(), true).unwrap();
    let read = Effect::ReadsPrivateData;
    permissions.issue(CHAT, &read, &design(), false).unwrap();

    let fs = Arc::new(MemoryFs::new());
    fs.link(CHAT, "f1", "Design", false);
    let apps = Arc::new(Apps::new(
        GrantStore::open(&dir.path().join("registry.db")).unwrap(),
        TokenKey::fixed([7; 32]),
    ));
    let scopes = Arc::new(EngineScopes::new(apps, clock));
    let host_clock = Arc::new(harness_host::ManualClock::new(1_800_000_000_000));
    let spawner = Arc::new(MemorySpawner::new(host_clock.clone()));
    let model = Arc::new(ScriptedModel::default());
    let store = Arc::new(MemoryStore::new());
    // The deprecated fields must still be named; the files kit carries
    // what `files` did.
    #[allow(deprecated)]
    let deps = Deps {
        store: store.clone(),
        model: model.clone(),
        clients: Arc::new(MemoryClients::default()),
        scopes: scopes.clone(),
        blobs: Arc::new(MemoryBlobs::default()),
        spawner: spawner.clone(),
        clock: host_clock,
        executor: Arc::new(InProcessExecutor::new(spawner.clone())),
        locale: Arc::new(FixedLocale),
        kits: vec![harness_toolkit::FilesKit::new(fs)],
        results: Arc::new(harness_tools::MemoryResults::new()),
        presets: Arc::new(harness_host::MemoryPresets::default()),
        grants: Some(Arc::new(EngineGrants(permissions.clone()))),
        files: None,
        skills: None,
        web: Default::default(),
        exec: None,
    };
    let host = Host::new(deps, memory_config());
    let agents = EngineAgents::new(host.clone(), store, None)
        .with_scopes(scopes.clone())
        .with_approvals(permissions.clone());
    let chat = Caller::app(CHAT, AppKind::FirstParty);
    let created = spawner.block_on(host.create_session(
        &chat,
        &PresetId::from("test"),
        CreateOptions::default(),
    ));
    World {
        _dir: dir,
        host,
        agents,
        scopes,
        spawner,
        model,
        permissions,
        chat,
        session: created.unwrap(),
    }
}

#[test]
fn an_allow_once_is_a_signed_approval_of_that_one_call() {
    let w = world();
    let pending = w.write("a.md");
    // Asked, and not answered yet: nothing allows the call.
    assert_eq!(w.act(&pending), GrantAnswer::Ask);

    assert!(w.decide(&pending, Some(w.token(&pending))));
    assert!(w.held(&pending));
    // The call acts once on the person's answer, and only once.
    assert_eq!(w.act(&pending), GrantAnswer::Allow);
    assert_eq!(w.act(&pending), GrantAnswer::Ask);
}

#[test]
fn a_decision_the_host_refuses_leaves_no_approval() {
    let w = world();
    let pending = w.write("b.md");
    // No user-action token: the host refuses the decision.
    assert!(!w.decide(&pending, None));
    assert!(!w.held(&pending));
    assert_eq!(w.act(&pending), GrantAnswer::Ask);
    // A token for another approval does not verify either.
    let other = harness_core::ApprovalId::from("elsewhere");
    let token = w
        .scopes
        .mint(&w.chat, &w.session, Target::Approval(other.clone()))
        .unwrap();
    assert!(!w.decide(&pending, Some(token.0)));
    assert_eq!(w.act(&pending), GrantAnswer::Ask);
}

/// "Allow for this chat" goes to the grants as a session approval and
/// signs nothing.
#[test]
fn an_allow_for_this_chat_signs_nothing() {
    let w = world();
    let pending = w.write("c.md");
    let offered = pending.request.remember.clone();
    assert!(offered.is_some_and(|r| r.rank() >= Remember::Session.rank()));
    let token = Some(w.token(&pending));
    assert!(w.decide_for(&pending, token, Some(Remember::Session)));
    assert!(!w.held(&pending), "a session answer was signed");
    // The session approval allows the use, with no approval to spend.
    assert_eq!(w.act(&pending), GrantAnswer::Allow);
}
