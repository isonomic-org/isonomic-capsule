// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Isonomic engine. Starts tier 0 (registry, broker) and tier 1
//! (PostgreSQL and the cache and queue service), registers the lazy tier
//! (the vector database, started on first use), logs where each bundled
//! binary resolved and how long the cold start took, then serves the
//! `system` interface until asked to stop, and stops everything in reverse
//! order.

use std::process::ExitCode;
use std::sync::Arc;

use broker::StackSystem;
use capsule_core::config::ENV_PROFILE;
use capsule_core::{EngineConfig, HardwareSource, Profile, SystemClock, SystemHardware, Tier};
use packaging::Bundle;
use registry::ServiceRegistry;
use supervisor::cache::{self, CacheLayout};
use supervisor::postgres::{self, PostgresLayout};
use supervisor::vector::{self, VectorLayout};
use supervisor::ChildEnv;

mod backup_account;
mod backups;
mod catalogue;
mod commands;
mod failures;
mod lifecycle;
mod memory;
mod problems;
mod scheduled;
mod sign_in;
mod start;
#[cfg(test)]
mod test_log;

type AnyError = Box<dyn std::error::Error + Send + Sync>;

/// One line of the engine's log, kept for a panic report too.
fn log(line: impl AsRef<str>) {
    reports::log::line(line.as_ref());
    #[cfg(test)]
    test_log::keep(line.as_ref());
}

async fn run() -> Result<(), AnyError> {
    // Before anything else: a stop signal during a slow start is a request
    // for an orderly stop, not the end of the process.
    let mut signals = lifecycle::StopSignals::install()?;
    let config = EngineConfig::from_environment()?;
    let paths = &config.paths;
    paths.create_dirs()?;
    log(format!("capsule directory: {}", paths.root().display()));
    let Some(start::Opened { listener, marker }) = start::open(paths)? else {
        return Ok(());
    };
    let hardware: Arc<dyn HardwareSource> = Arc::new(SystemHardware);
    // Problem reports, from here on: the Capsule was not refused.
    let reporter = problems::install(paths, &marker, hardware.probe().total_memory_bytes);
    backups::put_in_place(paths)?;
    if let Err(unfinished) = start::check_registry(paths, &reporter, &SystemClock) {
        // A stop signal during the wait is a deliberate stop: exit 0.
        return start::stop(unfinished, listener, paths, &mut signals)
            .await
            .map_or(Ok(()), Err);
    }
    if let Some(raw) = &config.profile_override_invalid {
        log(format!(
            "{ENV_PROFILE}={raw:?} is not a profile (low, standard, high); probing instead"
        ));
    }
    let (profile, source) = match config.profile_override {
        Some(profile) => (profile, format!("override {ENV_PROFILE}")),
        None => {
            let total = hardware.probe().total_memory_bytes;
            let gib = total as f64 / (1u64 << 30) as f64;
            (
                Profile::from_total_memory(total),
                format!("detected, {gib:.1} GiB"),
            )
        }
    };
    log(format!("hardware profile: {profile} ({source})"));
    problems::set_profile(&reporter, &profile.to_string());

    // Tier 0: the registry and the broker socket, bound above so a second
    // engine is refused early and the window can watch the services start.
    // One store for `registry.db`: its schema, its settings and the threads
    // SQLite runs on. Everything below that opens the file shares it.
    let store = registry::Store::open(&paths.registry_db())?;
    if store.journal_mode() != "wal" {
        log(format!(
            "the registry stays in journal mode {} for this run: another process held it",
            store.journal_mode()
        ));
    }
    let registry = Arc::new(ServiceRegistry::on(store.clone()));
    log(format!(
        "listening on {} and, for the window, {}",
        paths.engine_socket().display(),
        paths.window_socket().display()
    ));

    let triple = packaging::host_triple().ok_or("this platform has no bundled services")?;
    let bundle = Bundle::locate(config.bundle_dir.clone(), &std::env::current_exe()?, triple);
    let layout = PostgresLayout {
        postgres: bundle.binary(postgres::NAME, "bin/postgres"),
        initdb: bundle.binary(postgres::NAME, "bin/initdb"),
        data_dir: paths.service_dir(postgres::NAME),
        socket_dir: paths.service_socket_dir(postgres::NAME),
    };
    let cache_layout = CacheLayout {
        program: bundle.binary(cache::SIDECAR, cache::PROGRAM),
        data_dir: paths.service_dir(cache::NAME),
        socket_dir: paths.service_socket_dir(cache::NAME),
    };
    let vector_layout = VectorLayout {
        program: bundle.binary(vector::SIDECAR, vector::PROGRAM),
        data_dir: paths.service_dir(vector::NAME),
    };
    let programs = [
        ("postgres", &layout.postgres),
        ("initdb", &layout.initdb),
        (cache::NAME, &cache_layout.program),
        (vector::NAME, &vector_layout.program),
    ];
    for (name, path) in programs {
        log(format!(
            "binary {name}: {} ({})",
            path.display(),
            Bundle::status(path).as_str()
        ));
    }

    let prepared = postgres::prepare(&layout, profile, ChildEnv::minimal()).await?;
    if prepared.initialized_now {
        log("postgres: first-time setup done");
    }
    if prepared.unclean_shutdown {
        log("postgres: last shutdown was unclean, allowing recovery time");
    }
    let mut service = prepared.config;
    service.logs_dir = Some(paths.logs_dir());
    service.pid_file = Some(paths.run_dir().join("postgres.pid"));
    cache::prepare(&cache_layout).await?;
    let mut cache_service = cache::service(&cache_layout, profile, ChildEnv::minimal());
    cache_service.logs_dir = Some(paths.logs_dir());
    cache_service.pid_file = Some(paths.run_dir().join("cache.pid"));

    // The memory gate and its one ledger for the process: memory promised
    // to a model that is still starting counts against every other gated
    // start, services included (`memory`).
    let memory = memory::Memory::new(profile, Arc::clone(&hardware));
    let mut stack = memory.stack(Some(Arc::clone(&registry)));
    stack.add(postgres::NAME, Tier::T1, service);
    stack.add(cache::NAME, Tier::T1, cache_service);
    // The vector database, on the lazy tier: `Stack::ensure_started` starts
    // it on first use. It declares no footprint, so the RAM gate is not
    // asked. One left running by an engine that died is stopped now, since
    // this engine holds the socket. A fault here is not fatal.
    let vector = vector::register(&mut stack, &vector_layout, profile, paths).await;
    if let Some(pid) = vector.stopped {
        log(format!(
            "vector: stopped one left running by an earlier engine (pid {pid})"
        ));
    }
    if let Err(error) = &vector.service {
        log(format!(
            "vector: its folder or key could not be made, so it is unavailable until the next start: {error}"
        ));
    }
    let stack = Arc::new(stack);
    problems::watch_services(&reporter, &stack);

    let total_memory_bytes = hardware.probe().total_memory_bytes;
    let system = StackSystem::new(Arc::clone(&stack), Some(registry), hardware, profile);
    // A service that stopped on a full disk starts again once space is freed.
    system.retry_when_room(broker::Room::new(
        paths.root(),
        Arc::new(capsule_core::SystemDisk),
    ));
    let apps = Arc::new(broker::Apps::new(
        registry::GrantStore::on(store.clone()),
        broker::TokenKey::load_or_create(&paths.token_key())?,
    ));
    // The model gateway: local models in the Capsule, run by the bundled
    // llama.cpp server under the same memory gate. Without the server it
    // still lists installed models and answers streams `model_unavailable`.
    let llama = bundle.binary("llama-server", "llama-server");
    let llama_status = Bundle::status(&llama);
    log(format!(
        "binary llama-server: {} ({})",
        llama.display(),
        llama_status.as_str()
    ));
    let server = (llama_status == packaging::BinaryStatus::Executable).then_some(llama);
    // Intel Macs run models on the CPU: talk to the smallest by default.
    let slow = cfg!(all(target_os = "macos", target_arch = "x86_64")) || profile == Profile::Low;
    // The engine's one secret store: the computer's key store, or memory
    // for a scratch Capsule and where no key store answers (said once).
    let (secrets, note) = vault::engine(marker.scratch);
    let backup_secrets = Arc::clone(&secrets);
    if let Some(note) = note {
        log(note);
    }
    // The person's remote model providers, their keys beside the
    // connections' secrets. An unreadable list serves none and is left as
    // it is.
    let providers = gateway::providers::Providers::open(paths.root(), Arc::clone(&secrets));
    // The built-in model catalogue, or a test's (`catalogue`).
    let chosen = catalogue::choose(|name| std::env::var(name).ok())?;
    for note in &chosen.notes {
        log(note);
    }
    let mut models = memory.gateway(chosen.manifest, paths.models_dir(), server, slow);
    if let Some(source) = chosen.source {
        models = models.with_source(source);
    }
    if let Some(floor) = chosen.memory_floor {
        models = models.with_memory_floor(floor);
    }
    let gateway = Arc::new(
        models
            .with_machine(gateway::Machine {
                profile: profile.to_string(),
                total_memory_bytes,
            })
            // A reader who answers after ten minutes keeps the warm model and
            // its cache on the standard profile.
            .with_idle_unload(profile.model_idle_unload())
            .with_on_worker(problems::on_worker(&reporter)),
    );
    // Remote models off for this run: read once, here, before anything
    // reaches a provider.
    let remote = std::env::var(gateway::REMOTE_MODELS_ENV).ok();
    if !gateway::remote_models_from(remote.as_deref()) {
        gateway.set_remote_models(false);
        log(format!(
            "remote models: off ({})",
            gateway::REMOTE_MODELS_ENV
        ));
    }
    let gateway = match providers {
        Ok(providers) => {
            let gateway = Arc::new(
                Arc::try_unwrap(gateway)
                    .unwrap_or_else(|_| unreachable!("the gateway is not shared yet"))
                    .with_providers(Arc::new(providers)),
            );
            // List each provider's models again, off the start path; not
            // while remote models are off, so nothing reaches a provider.
            tokio::spawn(gateway.keep_providers_listed());
            gateway
        }
        Err(e) => {
            log(format!("providers unavailable: {e}"));
            gateway
        }
    };
    // The agents host, on the gateway's models.
    let locale = agents::deps::EngineLocale::from_system();
    log(format!(
        "locale: {} ({} min), {}",
        locale.zone, locale.offset_minutes, locale.language
    ));
    // The person's tool server connections, reconnected now. A local
    // server gets the minimal environment and a search path that finds
    // the usual command-line tools; nothing else. Its home is a private
    // folder of its own in the Capsule, never the person's: it runs
    // sandboxed, away from the person's files.
    let server_env = ChildEnv::minimal().with("PATH", connections::wire::LOCAL_SERVER_PATH);
    let server_env = server_env
        .vars()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let port = config.sign_in_port;
    let connections =
        match connections::wire::open_for_engine(paths.root(), server_env, secrets, port) {
            Ok(list) => Some(list),
            Err(e) => {
                log(format!("connections unavailable: {e}"));
                None
            }
        };
    // The person's Isonomic ID, made from the computer's key store the first
    // time the window asks for it, and the directory of accepted logs.
    // A scratch Capsule (the window's self-check) may keep its keys in
    // memory, so it writes nothing to the person's keychain.
    let asked = std::env::var(identity::store_choice::ENV_KEY_STORE).ok();
    let (key_store, note) = identity::store_choice::choose(asked.as_deref(), marker.scratch);
    if let Some(note) = note {
        log(note);
    }
    let person = identity::Person::new(
        paths.root(),
        &marker.capsule_id,
        identity::store_choice::backend(key_store),
        Arc::new(capsule_core::SystemClock),
    );
    for note in person.logs().notes() {
        log(note);
    }
    let mut identity = identity::IdentityService::new(person).with_apps(Arc::clone(&apps));
    // The home folder and the private places in it can never be linked.
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        identity = identity.with_home(&home);
    }
    // Apps approved before they got grants (a Capsule from an earlier
    // build) get them now, in the background, once the person has an ID.
    {
        let identity = identity.clone();
        tokio::task::spawn_blocking(move || match identity.fill_in() {
            Ok(0) => {}
            Ok(n) => log(format!(
                "issued grants to {n} app(s) approved before they had them"
            )),
            Err(e) => log(format!("could not issue grants yet: {e}")),
        });
    }
    // What the person lets each app's sessions reach: the host asks these.
    let grants = Arc::new(agents::EngineGrants(identity.permissions()));
    // One blob store for `blobs.*`, the agents host's attachments and what
    // a change to a linked folder replaces.
    let blobs =
        broker::Blobs::open(&paths.blobs_dir(), &paths.registry_db()).map_err(|e| e.message)?;
    let attachments = Arc::new(agents::EngineBlobs::new(blobs.clone(), store.clone()));
    // The files kit over the linked folders, checking the grant at every
    // call; a trashed item goes to the system Trash.
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let data = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from);
    let mut files = agents::EngineFiles::new(identity.permissions());
    if let Some(home) = home {
        let trash = agents::files::Trash::of_system(&home, data.as_deref());
        let clock = Arc::new(capsule_core::SystemClock);
        files = files.with_changes((*attachments).clone(), trash, clock);
    }
    let files = Arc::new(files);
    let host = agents::start_with_files(
        agents::Parts {
            store: Arc::new(agents::SqliteSessionStore::on(store.clone())),
            scopes: Arc::new(agents::EngineScopes::new(
                Arc::clone(&apps),
                Arc::new(capsule_core::SystemClock),
            )),
            // A title waits for quiet after its turn and yields to the person's
            // next prompt, so a quick follow-up never waits behind one.
            model: Arc::new(
                agents::GatewayModel::new(Arc::clone(&gateway))
                    .with_title_quiet(agents::TITLE_QUIET),
            ),
            locale,
            profile,
            // Ask the person, a to-do list, a plan, the time: offered to
            // sessions whose preset allows them.
            engine_tools: true,
            gateway: Some(Arc::clone(&gateway)),
            // The connected apps' tools, over the person's connections:
            // each app reaches only those its approved manifest names.
            connections: connections.as_ref().map(|list| {
                let access = connections::access::Approved(Arc::clone(&apps));
                Arc::new(connections::service::Service::new(
                    Arc::clone(list),
                    Arc::new(access),
                )) as _
            }),
            // Sandboxed commands, when the flag is on and the OS holds them.
            commands: commands::agent_commands(config.agent_sandbox, paths).await,
        },
        Some(grants),
        Some(attachments),
        Some(files),
    )
    .await
    .map_err(|e| format!("the agents host did not start: {e:?}"))?;
    let host = Arc::new(host);
    // Local automations: their runs are the apps' agent sessions.
    let agents: Arc<dyn broker::Agents> = host.clone();
    // Their first look waits until the core services' start has settled.
    let (start_settled, settled) = tokio::sync::oneshot::channel();
    let scheduled = scheduled::start(store.clone(), agents, Arc::clone(&apps), settled).await;
    // Each approved app's schemas are placed from the grants before any
    // app runs; a store that cannot be read places nothing yet, and each
    // app is placed as it is set up.
    let approved = apps.manifests().unwrap_or_default();
    let signed_in = sign_in::serve(paths.root(), identity.clone(), gateway.clone());
    let (account, wallet) = (signed_in.wire, signed_in.wallet);
    let (id, stack2) = (&marker.capsule_id, Arc::clone(&stack));
    let remote = Arc::clone(&gateway);
    let remote = Arc::new(move || remote.remote_models_on());
    let backups = backups::serve(
        paths,
        id,
        backup_secrets,
        backups::Who {
            identity: identity.clone(),
            account: signed_in.backups,
        },
        stack2,
        remote,
    );
    let services = broker::Services {
        account,
        backup: Arc::new(backups.service.clone()),
        wallet,
        apps,
        blobs,
        events: broker::Events::default(),
        sql: broker::Sql::new(Arc::new(
            appdb::PgDatabase::new(
                layout.socket_dir.clone(),
                postgres::SOCKET_PORT,
                postgres::SUPERUSER,
                postgres::DATABASE,
            )
            .placed(&approved),
        )),
        agents: host.clone(),
        models: gateway.clone(),
        identity: Arc::new(identity),
        connections: match &connections {
            Some(list) => Arc::new(connections::wire::Wire(Arc::clone(list))),
            None => Arc::new(broker::NoConnections),
        },
    };
    let (closing, closed) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(broker::serve_until(
        listener,
        system.clone(),
        Arc::new(services),
        async {
            let _ = closed.await;
        },
    ));

    // A failed start does not end the engine: it keeps serving status so the
    // window can show what went wrong. The start runs beside the wait for a
    // stop, so a stop asked for meanwhile is heard at once.
    let starting = {
        let (stack, system) = (Arc::clone(&stack), system.clone());
        tokio::spawn(async move {
            match stack.start_tier_0_1().await {
                Ok(elapsed) => {
                    system.set_cold_start(elapsed);
                    log(format!("cold start: {} ms", elapsed.as_millis()));
                }
                Err(error) => log(format!("core services did not start: {error}")),
            }
            let _ = start_settled.send(());
        })
    };

    tokio::select! {
        _ = system.shutdown_requested() => log("shutdown requested over the socket"),
        why = signals.received() => log(why),
    }

    backups.stop();
    let running = lifecycle::Running {
        closing,
        server,
        agents: Box::pin(async move {
            if let Some(scheduled) = scheduled {
                scheduled.stop().await;
            }
            host.shutdown().await
        }),
        models: Box::pin(async move { gateway.shutdown().await }),
        starting,
        services: Box::pin(async move { stack.shutdown().await }),
        sockets: vec![paths.window_socket(), paths.engine_socket()],
        limits: lifecycle::Limits::default(),
    };
    running.shut_down().await;
    log("stopped");
    Ok(())
}

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            log(format!("fatal: {error}"));
            return ExitCode::FAILURE;
        }
    };
    let code = match runtime.block_on(run()) {
        Ok(()) => ExitCode::SUCCESS,
        // Logged already; its own code, so it can be told apart.
        Err(error) if error.is::<start::Unfinished>() => ExitCode::from(start::UNFINISHED_EXIT),
        Err(error) => {
            log(format!("fatal: {error}"));
            ExitCode::FAILURE
        }
    };
    lifecycle::leave(runtime, lifecycle::LEFTOVER_WORK);
    code
}
