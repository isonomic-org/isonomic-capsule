// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Assemble the harness host from the engine's parts.

use std::sync::Arc;

use harness_core::Profile;
use harness_host::{
    memory_config, BlobStore, Deps, Host, InProcessExecutor, MemoryBlobs, ModelClient, Spawner,
};
use harness_log::all_meta;
use harness_toolkit::{toolkit, ConnectorsKit, FilesKit};
use harness_tools::{Kit, MemoryResults};

use crate::deps::{EngineLocale, TokioSpawner, WallClock};
use crate::{ConnectedApps, EngineAgents, EngineBlobs, EngineScopes, SqliteSessionStore};

/// The tool kits the engine serves, in the order their tools are offered:
/// the files kit over the person's linked folders, then the connectors kit
/// over their connected apps. Skills, the web and browser kits and the
/// shell kit are not served yet.
fn kits(
    files: Option<Arc<dyn harness_toolkit::files::FileSystem>>,
    connections: Option<Arc<dyn harness_toolkit::services::Connections>>,
) -> Vec<Arc<dyn Kit>> {
    let files = files.map(|fs| FilesKit::new(fs) as Arc<dyn Kit>);
    let connections = connections.map(|c| ConnectorsKit::new(c) as Arc<dyn Kit>);
    files.into_iter().chain(connections).collect()
}

/// What the engine supplies to the agents host.
pub struct Parts {
    pub store: Arc<SqliteSessionStore>,
    pub scopes: Arc<EngineScopes>,
    pub model: Arc<dyn ModelClient>,
    pub locale: EngineLocale,
    pub profile: capsule_core::Profile,
    /// Offer the harness's engine tools (ask the person, a to-do list, a
    /// plan, the time) to sessions whose preset allows them, on every
    /// model the gateway serves (each reports that it calls tools).
    pub engine_tools: bool,
    /// Checks the model a session is created with (the stream rule);
    /// `None` passes any name, for hosts on a scripted model.
    pub gateway: Option<Arc<gateway::Gateway>>,
    /// The person's connected apps. Their tools (`connections`,
    /// `connection_read`, `connection_act`) are offered to sessions whose
    /// preset allows them; `connection_act` goes through the harness's
    /// approval, never run without asking.
    pub connections: Option<Arc<dyn harness_toolkit::services::Connections>>,
    /// Sandboxed commands (`ISONOMIC_AGENT_SANDBOX=on`): offers
    /// `run_command` to sessions whose preset allows it; the harness asks
    /// the person about every call. `None` offers no way to run anything.
    pub commands: Option<crate::AgentCommands>,
}

fn profile(p: capsule_core::Profile) -> Profile {
    match p {
        capsule_core::Profile::Low => Profile::Low,
        capsule_core::Profile::Standard => Profile::Standard,
        capsule_core::Profile::High => Profile::High,
    }
}

/// Build the host, seal turns a previous engine left open, and serve.
/// Limits and the policy ceiling are the harness's defaults; attachments
/// are kept in memory, for hosts without the engine's blobs
/// ([`start_with_blobs`]).
pub async fn start(parts: Parts) -> Result<EngineAgents, harness_host::HostError> {
    start_with_grants(parts, None).await
}

/// The same, with the person's grants: what each session may reach
/// (linked folders, kit switches, remembered approvals). The host asks
/// them before it offers or judges a kit tool, passes on what a person
/// chose to remember, and drops a purged session's approvals. `None`
/// offers no kit at all.
pub async fn start_with_grants(
    parts: Parts,
    grants: Option<Arc<dyn harness_toolkit::Grants>>,
) -> Result<EngineAgents, harness_host::HostError> {
    start_with_blobs(parts, grants, None).await
}

/// The same, with the blobs apps store as the attachments' store: an
/// attachment names one of the session's app's blobs, and is read back
/// from it after a restart. `None` keeps attachments in memory.
pub async fn start_with_blobs(
    parts: Parts,
    grants: Option<Arc<dyn harness_toolkit::Grants>>,
    blobs: Option<Arc<EngineBlobs>>,
) -> Result<EngineAgents, harness_host::HostError> {
    start_with_files(parts, grants, blobs, None).await
}

/// The same, with the files kit served over `files`, the person's linked
/// folders ([`crate::EngineFiles`]). Its tools are offered only where a
/// grant could cover them. `None` serves no files tool.
pub async fn start_with_files(
    parts: Parts,
    grants: Option<Arc<dyn harness_toolkit::Grants>>,
    blobs: Option<Arc<EngineBlobs>>,
    files: Option<Arc<dyn harness_toolkit::files::FileSystem>>,
) -> Result<EngineAgents, harness_host::HostError> {
    if let Some(engine) = &blobs {
        match engine.at_start().await {
            Ok(0) => {}
            Ok(n) => {
                capsule_core::log::line(&format!("agents: deleted {n} blob file(s) with no row"))
            }
            Err(e) => capsule_core::log::line(&format!("agents: could not tidy the blobs: {e}")),
        }
    }
    let spawner: Arc<dyn Spawner> = Arc::new(TokioSpawner);
    let clients = Arc::new(ConnectedApps::default());
    // The fields the harness deprecated in favour of kits must still be
    // named; each is left empty, and the kits carry what they did.
    #[allow(deprecated)]
    let deps = Deps {
        store: parts.store.clone(),
        model: parts.model,
        clients: clients.clone(),
        scopes: parts.scopes.clone(),
        blobs: match &blobs {
            Some(engine) => Arc::clone(engine) as Arc<dyn BlobStore>,
            None => Arc::new(MemoryBlobs::default()),
        },
        spawner: Arc::clone(&spawner),
        clock: Arc::new(WallClock),
        executor: Arc::new(InProcessExecutor::new(spawner)),
        locale: Arc::new(parts.locale.clone()),
        kits: kits(files, parts.connections),
        // Cut results are kept in memory: they live and die with the
        // engine's run, so `result_read` finds none after a restart.
        results: Arc::new(MemoryResults::new()),
        presets: parts.store.clone(),
        grants,
        files: None,
        skills: None,
        web: Default::default(),
        exec: None,
    };
    let mut config = memory_config();
    config.tools = match parts.engine_tools {
        true => toolkit(Arc::new(parts.locale)),
        false => Vec::new(),
    };
    if let Some(commands) = &parts.commands {
        config
            .tools
            .push(Arc::new(crate::RunCommand::new(commands.clone())));
    }
    config.profile = Some(profile(parts.profile));
    let host = Host::new(deps, config);
    host.recover().await?;
    // Workspaces whose sessions a purge took while no engine was there to
    // remove them, before any command runs.
    if let Some(commands) = &parts.commands {
        let live = all_meta(&*parts.store, None).await?;
        commands
            .prune_workspaces(live.into_iter().map(|m| m.id).collect())
            .await;
    }
    Ok(EngineAgents::new(host, parts.store, parts.gateway)
        .with_scopes(parts.scopes)
        .with_clients(clients)
        .with_blobs(blobs)
        .with_commands(parts.commands))
}
