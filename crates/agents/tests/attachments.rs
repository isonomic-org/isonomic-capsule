// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Attachments in agent sessions, end to end: an app stores a file with
//! `blobs.put` and sends it in `sessions.send`; the model sees it, and
//! sees it again after the engine restarts. Only a whole blob of the
//! session's own app is taken, as its block describes it. Each engine runs
//! on its own runtime over the same Capsule, with a scripted model.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use agents::{deps::EngineLocale, EngineBlobs, EngineScopes, Parts, SqliteSessionStore};
use broker::{Apps, Blobs, Events, Services, Sql, StackSystem, TokenKey};
use capsule_core::{CapsulePaths, FixedHardware, Profile, SystemClock};
use harness_core::future::BoxStream;
use harness_core::{Attachment, BlobId, Block, ErrorInfo};
use harness_host::{CancelToken, ModelCaps, ModelClient, ScriptedModel};
use harness_log::{ModelEvent, ModelRequest};
use isonomic_client::{unix_connector, AppClient, Client, ClientError, Options, SessionUpdate};
use isonomic_proto::agents::SessionId;
use isonomic_proto::manifest::{AgentsAccess, BlobAccess};
use isonomic_proto::{Call, Capabilities, ErrorCode, Manifest};
use registry::GrantStore;
use tokio::runtime::Runtime;

/// The scripted model, and how many attachment links the registry held
/// as each request reached it.
struct Watched {
    model: ScriptedModel,
    store: registry::Store,
    links: Mutex<Vec<i64>>,
}

impl ModelClient for Watched {
    fn caps(&self, model: &str) -> ModelCaps {
        self.model.caps(model)
    }

    fn stream(
        &self,
        req: ModelRequest,
        cancel: CancelToken,
    ) -> BoxStream<'static, Result<ModelEvent, ErrorInfo>> {
        let count = self.store.read_blocking(|conn| {
            conn.query_row("SELECT COUNT(*) FROM session_blobs", [], |r| r.get(0))
        });
        self.links.lock().unwrap().push(count.unwrap());
        self.model.stream(req, cancel)
    }
}

struct Engine {
    shell: Client,
    model: Arc<Watched>,
    blobs: Blobs,
}

fn manifest(name: &str) -> Manifest {
    Manifest {
        id: format!("com.isonomic.{name}"),
        name: name.into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            agents: Some(AgentsAccess::default()),
            blobs: Some(BlobAccess::default()),
            ..Default::default()
        },
        schemas: vec![],
    }
}

/// The engine as the engine binary wires it: one blob store for `blobs.*`
/// and the agents host. Each app may store `quota` bytes.
async fn engine(root: &std::path::Path, quota: u64) -> Engine {
    let paths = CapsulePaths::new(root);
    let apps = Arc::new(Apps::new(
        GrantStore::open(&paths.registry_db()).unwrap(),
        TokenKey::fixed([5; 32]),
    ));
    let store = registry::Store::open(&paths.registry_db()).unwrap();
    let blobs = Blobs::open(&paths.blobs_dir(), &paths.registry_db())
        .unwrap()
        .with_quota(quota);
    let model = Arc::new(Watched {
        model: ScriptedModel::default(),
        store: store.clone(),
        links: Mutex::default(),
    });
    let parts = Parts {
        store: Arc::new(SqliteSessionStore::on(store.clone())),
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
        connections: None,
        commands: None,
    };
    let attachments = Arc::new(EngineBlobs::new(blobs.clone(), store));
    let host = agents::start_with_blobs(parts, None, Some(attachments))
        .await
        .unwrap();
    let services = Services {
        apps,
        blobs: blobs.clone(),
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
    let stack = Arc::new(supervisor::Stack::new(None));
    let hardware = Arc::new(FixedHardware::with_total(16 << 30));
    let system = StackSystem::new(stack, None, hardware, Profile::Standard);
    let bound = broker::bind(&paths.engine_socket()).unwrap();
    tokio::spawn(broker::serve(bound, system, Arc::new(services)));
    let shell = Client::start(
        &tokio::runtime::Handle::current(),
        unix_connector(paths.window_socket()),
        Options::new("test"),
    );
    Engine {
        shell,
        model,
        blobs,
    }
}

fn attachment(handle: &str, media_type: &str, bytes: u64) -> Block {
    Block::Attachment(Attachment {
        blob: BlobId::new(handle),
        name: "notes.md".into(),
        media_type: media_type.into(),
        bytes,
        text: Some("Buy oat milk.".into()),
    })
}

/// Send `content` and wait for its turn to end; the end's sequence number.
async fn send_and_wait(
    app: &AppClient,
    session: &SessionId,
    content: Vec<Block>,
    from: u64,
) -> u64 {
    let mut stream = app.agents().subscribe(session, from).await.unwrap();
    app.agents().send(session, content).await.unwrap();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), stream.next()).await;
        if let SessionUpdate::Event(e) = next.expect("no turn end within 10 s").unwrap() {
            let value = serde_json::to_value(&*e).unwrap();
            if value["type"] == "turn.end" {
                return value["seq"].as_u64().expect("a sequence number");
            }
        }
    }
}

fn code(result: Result<bool, ClientError>) -> ErrorCode {
    match result {
        Err(ClientError::Engine(e)) => e.code,
        other => panic!("not refused: {other:?}"),
    }
}

/// How many times the model was shown the attachment, in the reply
/// request for `prompt` (a title request may come after it).
fn shown(model: &Watched, prompt: &str) -> usize {
    let requests = model.model.requests.lock().unwrap();
    let reply = requests
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .find(|r| r.contains(prompt))
        .expect("a request for the prompt");
    reply.matches("Buy oat milk.").count()
}

const NOTES: &[u8] = b"# Notes\nBuy oat milk.\n";

#[test]
fn an_attachment_reaches_the_model_and_is_read_back_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let size = NOTES.len() as u64;
    let first = Runtime::new().unwrap();
    let (token, session, handle, seq) = first.block_on(async {
        let engine = engine(dir.path(), 1 << 20).await;
        let token = engine.shell.grant(manifest("notes")).await.unwrap();
        let notes = engine.shell.scoped(token.clone());
        let handle = notes
            .blobs()
            .put("text/markdown", NOTES)
            .await
            .unwrap()
            .handle;
        let session = notes.agents().create("chat").await.unwrap();
        engine.model.model.text("Noted.");
        let content = vec![
            Block::text("Remember this"),
            attachment(&handle, "text/markdown", size),
        ];
        let seq = send_and_wait(&notes, &session, content, 0).await;
        assert_eq!(shown(&engine.model, "Remember this"), 1);
        // The link was in the registry before the request reached the model.
        assert_eq!(engine.model.links.lock().unwrap()[0], 1);
        (token, session, handle, seq)
    });
    drop(first);

    let second = Runtime::new().unwrap();
    second.block_on(async {
        let engine = engine(dir.path(), 1 << 20).await;
        let notes = engine.shell.scoped(token);
        // The earlier message is rebuilt with its attachment, and the same
        // blob is taken again.
        engine.model.model.text("Still noted.");
        let content = vec![
            Block::text("And again"),
            attachment(&handle, "text/markdown", size),
        ];
        send_and_wait(&notes, &session, content, seq).await;
        assert_eq!(shown(&engine.model, "And again"), 2);
        assert_eq!(engine.model.links.lock().unwrap()[0], 1);
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_whole_blob_of_the_sessions_app_as_its_block_says_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path(), 64).await;
    let notes = engine
        .shell
        .scoped(engine.shell.grant(manifest("notes")).await.unwrap());
    let other = engine
        .shell
        .scoped(engine.shell.grant(manifest("other")).await.unwrap());
    let session = notes.agents().create("chat").await.unwrap();
    let size = NOTES.len() as u64;
    let agents = notes.agents();

    let theirs = other
        .blobs()
        .put("text/markdown", NOTES)
        .await
        .unwrap()
        .handle;
    let shells = engine
        .shell
        .blobs()
        .put("text/markdown", NOTES)
        .await
        .unwrap()
        .handle;
    let create = Call::BlobsCreate {
        content_type: "text/markdown".into(),
        size,
    };
    let half = match engine
        .blobs
        .answer(Some("com.isonomic.notes"), create)
        .unwrap()
    {
        isonomic_proto::Reply::Blob(info) => info.handle,
        other => panic!("{other:?}"),
    };
    for handle in [&theirs, &shells, &half] {
        let sent = agents.send(&session, vec![attachment(handle, "text/markdown", size)]);
        assert_eq!(code(sent.await), ErrorCode::NotFound, "{handle}");
    }

    let mine = notes
        .blobs()
        .put("text/markdown", NOTES)
        .await
        .unwrap()
        .handle;
    let wrong_size = agents.send(&session, vec![attachment(&mine, "text/markdown", 3)]);
    assert_eq!(code(wrong_size.await), ErrorCode::BadRequest);
    let wrong_type = agents.send(&session, vec![attachment(&mine, "text/plain", size)]);
    assert_eq!(code(wrong_type.await), ErrorCode::BadRequest);
    assert!(engine.model.model.requests.lock().unwrap().is_empty());
    assert!(engine.model.links.lock().unwrap().is_empty());

    // An attached blob still counts in the app's quota: the half-written
    // one and this one take 2 × 22 of its 64 bytes.
    engine.model.model.text("Noted.");
    send_and_wait(
        &notes,
        &session,
        vec![attachment(&mine, "text/markdown", size)],
        0,
    )
    .await;
    let over = notes.blobs().put("text/markdown", NOTES).await;
    match over {
        Err(ClientError::Engine(e)) => assert_eq!(e.code, ErrorCode::TooLarge),
        other => panic!("not refused: {other:?}"),
    }

    // A purge of the app's sessions leaves its own blob, which it still reads.
    let purged = engine
        .shell
        .agents()
        .purge(Some("com.isonomic.notes"))
        .await;
    assert_eq!(purged.unwrap().blobs, 0);
    let (_, bytes) = notes.blobs().get(&mine).await.unwrap();
    assert_eq!(bytes, NOTES);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owner_check_on_an_attachment_reads_no_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path(), 1 << 20).await;
    let notes = engine
        .shell
        .scoped(engine.shell.grant(manifest("notes")).await.unwrap());
    let session = notes.agents().create("chat").await.unwrap();
    let handle = notes
        .blobs()
        .put("text/markdown", NOTES)
        .await
        .unwrap()
        .handle;
    // The blob's row is fine but its bytes cannot be read: the send is
    // still taken, since checking its owner needs only the row.
    let file = CapsulePaths::new(dir.path()).blobs_dir().join(&handle);
    std::fs::remove_file(file).unwrap();
    engine.model.model.text("Noted.");
    let size = NOTES.len() as u64;
    let sent = notes
        .agents()
        .send(&session, vec![attachment(&handle, "text/markdown", size)])
        .await;
    assert!(sent.is_ok(), "{sent:?}");
}
