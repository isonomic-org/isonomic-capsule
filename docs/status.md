# Engine status

Newest first. This file is the engine's status from now on. The history of each area, moved here from `isonomic-desktop/docs/architecture/<area>/status.md` at that repo's commit `eb30c136`, is in `docs/status/`:

- [Broker](status/engine-broker.md): the socket server and the wire interfaces (tokens, blobs, events, sql); older entries in [its earlier file](status/engine-broker-earlier.md).
- [Agents](status/agents.md): agent sessions over the harness host.
- [Gateway](status/gateway.md): local models, the catalogue, downloads and the chat workers; older entries in [its earlier file](status/gateway-earlier.md).
- [Remote model providers](status/providers.md): providers connected with the person's own key.
- [Registry](status/engine-registry.md): observed state, grants.
- [Engine core and supervisor](status/engine-supervisor.md): profiles, the lazy tier, the RAM gate.
- [Services](status/engine-services.md): the database, the cache, the vector database.
- [Packaging](status/packaging.md): bundled services and the app bundle.
- [Connections](status/connections.md): the person's tool servers, their sign-ins and tools; older entries in [its earlier file](status/connections-earlier.md).
- [Identity](status/identity.md): the person's Isonomic ID, apps' IDs and grants, the check on every call.
- [Identity, 16 Nov and earlier](status/identity-earlier.md): its older entries.
- [Problem reports](status/reports.md): the engine's own reports, the log ring, the shared crate.
- [Later modules](status/engine-later.md): reserved crates.
- [Earlier entries](status/earlier.md): entries of 6 Dec and before, moved out of this file.

## 2026-12-09 · The engine binary in a test of the whole engine

- **The commands stay as they are:** `cargo run --bin isonomic-capsule` and `cargo xtask fetch-sidecars` are unchanged. New beside them: `cargo xtask model-server-standin <dir> [--reply=<file>]` makes a bundle folder with a stand-in model server in place of the bundled one, and every service already fetched into `sidecars/` linked in beside it (`sidecars/` itself is not touched). Start the engine with `ISONOMIC_BUNDLE_DIR=<dir>`.
- **Two variables for such a test** (details in [Gateway](status/gateway.md)): `ISONOMIC_MODEL_MANIFEST=<absolute path>`, a model catalogue read in place of the built-in one, whose models may come from a plain address on this computer; and `ISONOMIC_MODEL_MEMORY_FLOOR=<bytes>`, a lower memory floor, read only together with a test catalogue.
- **What a test may leave out:** nothing has to be on Linux any more: the database, the cache, the vector database and the model server all fetch for x86_64 and arm64 Linux. The vector database starts on first use only. A test that gives the database and the cache stand-ins that exit sees `core services did not start` in the log, by design: the engine serves on, and models, downloads and agent sessions (kept in the registry) work without them; only `sql` calls need the database. The database refuses to run as root.
- **Tested:** `bin/isonomic-capsule/tests/model_turn.rs` starts the engine binary on a scratch Capsule with a test catalogue served by the test, a floor of zero and the stand-in server, then over the SDK's client: `models.recommended`, `models.download`, a turn stopped after its first word and continued to `done`, the continued request ending with the reply kept, and shutdown. It needs nothing fetched.

## 2026-12-09 · Built on SDK 19046b1 and harness 78b8f36

- **Pins:** `SDK_REF` `19046b1`, the harness crates at `78b8f36` (the SDK's). The host now lets only the shell or the app that owns a session answer its questions (`not_allowed_to_decide` otherwise, nothing written); an "allow for this session" answer covers the same tool on the same folder or site only, and never comes back once its grant is revoked; the host reads standing grants with an empty session id, which the engine's grants answer from standing grants alone (the harness's grants contract passes).

## 2026-12-09 · Built on SDK e49e3d5, harness 5418771 and inference feafa26

- **Pins:** `SDK_REF` `e49e3d5`, the harness at `5418771` (the SDK's), `INFERENCE_REF` `feafa26`. The host now writes a session's row before its events reach a subscriber, and cleans titles of thinking.
- **A model server's error reaches the person.** When the local model server ends a reply with an error, or the reply ends before the server marks it complete, the model client now says so; the turn fails with that reason (transient, so the host may try again) instead of only "the stream ended early".
- **A title asks for no thinking**, whatever its step's parameters say, so a small model gives the title straight away.
- **A model worker on its way out counts as stopped**; the next request starts it again.
- **A crashed model server's report names how it ended again** (`INFERENCE_REF` `6ad9678`): its log line carries the exit status once more, in the standard library's wording (`exit status: 1`, `signal: 9 (SIGKILL)`), which the engine's reports read as `exit code 1` and `signal 9`, as for every other service.

## 2026-12-09 · Continue after a stop in the reasoning

- **A reply stopped before its first words is asked for afresh on Continue** (`agents::model_request`). When only the model's reasoning had come, the reply left to continue is empty. A local model server asked to continue an empty reply starts inside the model's reasoning: some models then put the rest of the reasoning and its closing tag into the answer, and some refuse the request mid-stream, which ended the turn as "The model stream ended early". The request now leaves the empty reply out, so the model answers in full, its reasoning and text apart; a reply that had words is still continued from them. Closes #116 and #120.

## 2026-12-09 · Built on SDK 5cc7f6b and harness 91b1c17

- **`SDK_REF` moves to `5cc7f6b` and the harness crates to `91b1c17`**, the commit that SDK pins, so one harness is built. The engine follows the host's new contracts: an invalid input from the host answers `bad_request`; the engine's grants pass the new revoking contract (`identity::Permissions::revoke_on`): revoking a grant clears every session approval it covered, also where another grant still covers that scope, so the person is asked again there; the web and shell kits are not served yet (`web` default, `exec` none), and neither the files kit nor skills are, so the skill store and files contracts do not apply yet. Client tool calls now time out after the host's client timeout even while the app is connected.

## 2026-12-09 · A model's title is cleaned before it is used

- **A title the model writes is made fit to show before the harness takes it** (`agents::title_text`). A small model asked for a title can answer with its chat template's turn header, a thinking block, quotes, markdown or several lines; the engine keeps one short line (at most 80 characters) and drops a thinking block, closed or not. A reply with nothing left, such as one still thinking when its 64 tokens ran out, sends no text, so the chat gets its quick title from the first prompt as before. The title step's reasoning is never shown. Part of #119; that the session's summary carries the title by the time its `title` event arrives belongs to the harness host.

## 2026-12-09 · `system.retry`

- **The shell can retry a degraded service** (`system.retry`, `supervisor::Stack::retry`). The engine clears the service's restart window and starts it again in the background, a lazy one through the RAM gate, and answers `retrying {}`; the outcome (`starting`, then `healthy` or `degraded`) arrives as `service_status` events. A retry already under way answers `retrying` and starts no second one. Clearing the window stops the service first, so subscribers see `stopped` before `starting`. A name the engine does not run answers `unknown_service`, a service that is not degraded `not_degraded`. Closes #112.
- The `system` calls that need nothing of their connection (status, logs, profile, retry) are answered in `broker::system_calls`.

## 2026-12-09 · A preset's models: the manifest's rule first, for all of them

- **An app's own preset is checked against the manifest for every model it names before the gateway is asked about any** (`agents::service::check_preset_model`). A reply model the manifest allows but the gateway does not know no longer hides a title model outside the manifest: the app gets `capability_denied`, not `unknown_model`, whatever else the preset names. Closes #114.

## 2026-12-09 · Model downloads: the disk check on a new Capsule, files larger than the catalogue

- **The free-space check runs on a Capsule that has never held a model** (`gateway::disk::SystemDisk`). It read the `models` folder, which does not exist before the first download, and an unreadable volume was not refused; it now reads the nearest folder that exists. A first download that cannot fit is refused with `too_large` and how much to free, instead of filling the disk. Closes #113.
- **A file larger than the catalogue says is never kept** (`gateway::fetch`). A server that announces a different size is refused before anything is written; one that sends more than the model's size is cut off as soon as it does, and its part file is removed, as one that fails its checksum is. Only a short part is kept for the next try. Closes #121.

## 2026-12-09 · Built on SDK 890dea8: one owner per schema, exact numbers

- **`SDK_REF` moves to `890dea8`** and `UI_REF` to `07898bc`, the commit that SDK builds on.
- **`apps.grant` refuses a manifest that declares a schema another app declared** (`Manifest::check_owners` against every app ever approved, revoked ones too, checked under the same lock as the write, so two approvals cannot both take one). Schema names are checked by the SDK's `validate`: lowercase, at most 63 bytes, none of the names the engine keeps for itself. The database's own roles still refuse a schema another app owns.
- **A float the wire cannot carry arrives as text.** NaN and infinities read from the apps' database are answered as `"NaN"`, `"Infinity"` and `"-Infinity"` (the database's own spelling); the wire refuses them as numbers. Integers come only from integer columns of at most 64 bits; `numeric` still asks for a cast.

## 2026-12-09 · An app's quick answer to a client tool call is kept

- **A `tools.result` that arrives before the host starts waiting for it is held, not dropped** (`agents::ConnectedApps::handed`). The host writes a client tool call to the session's log a moment before it hands the call over; an app that read the call and answered at once could land in between, and the host dropped the answer as late, so the turn never ended. The answer now waits for the handover, at most 5 s. It goes straight on when the session's log shows the host holding the call for an app that was away (the host never hands those over), or the call closed already.

## 2026-12-09 · Events have a size limit

- **`events.publish` refuses an event over 64 KiB as JSON** (topic, data and sender) with `too_large`; larger content belongs in a blob or the app's database, with the event naming it. A scope keeps one shared copy of each event for all its subscribers, so what it holds for subscribers that fall behind is bounded (256 events × 64 KiB).

## 2026-12-09 · The socket folder must be the user's own

- **The run directory is checked through a handle that does not follow symlinks** (`capsule_core::CapsulePaths::create_dirs`). A symlink or a file in its place, or a directory that belongs to another user, is refused; a directory of the user's own is set back to user-only. This matters most for the short form under the shared temporary folder, used when the Capsule's path is too deep for a socket path.
- **The Capsule root, `logs` and `services` are created user-only** when the engine creates them; existing ones keep their permissions.

## 2026-12-09 · Built on SDK c40e613

- **`SDK_REF` moves to `c40e613`**, and the harness crates come from its public HTTPS address at the same commit (`d9511fb`), as the SDK's do, so one harness is built, not two. Purging sessions is the shell's alone now: an app's `sessions.purge` answers `capability_denied` (checked by `proto::auth`); the tests and the one-turn example purge from the shell, naming the app.

## 2026-12-08 · The window's SQL runs with an app's rights at most

- **The window's statements no longer run as the database's superuser** (`appdb`). In a schema an app owns they run as that app's role, so a view, function or trigger the app left there runs with no more than the app's own rights; anywhere else they run as `shell`, a role that owns nothing and is granted nothing. The engine's own role only sets roles and schemas up, on connections that search `pg_catalog` alone.

## 2026-12-08 · Only an app's schemas can be listed for reading

- **An app's manifest can list only another app's schema under `capabilities.sql.schemas`** (`appdb`). The database's own schemas (`pg_*`, `information_schema`, `public`) and any schema no app's role owns are refused, the app's statements answer `sql_error` saying so, and read access granted to them earlier is taken back. Declaring one of the database's own schemas as the app's own is refused too.

## 2026-12-08 · Client tools reach the app

- **An app's client tool calls are served** (`agents::ConnectedApps`). An app counts as connected while a broker connection it has called on is open; the broker tells the host as apps come and go. A call reaches the app as `tool.call` and its `tools.result` closes it. A call open when the app drops waits for it and closes once it answers again.
## 2026-12-08 · The chat preset's engine tools are offered

- **The engine serves its own tools** (`ask_user`, `todo`, `plan`, `now`) to sessions whose preset allows them, so a chat can ask the person a question. Every model the gateway serves takes them, as it takes the connection tools.

## 2026-12-08 · Review and QA: stress and integration tests, findings listed

- **Findings** of a review of every crate are in [qa/2026-12-08-review.md](qa/2026-12-08-review.md), each with where, how to reproduce and a suggested fix. Nothing is fixed in this change.
- **New stress tests** (hermetic, the heavy ones ignored): a flood of connections and hostile frames on the broker's socket, many apps' blobs at once, the engine killed with SIGKILL in the middle of blob writes, app SQL under contention and cancellation, many agent sessions with streams stopped and started again, the RAM ledger under concurrent reservations, the registry killed mid-write, a full disk, and restart storms in the supervisor.
- **New opt-in integration tests** against the real bundled programs: many apps' SQL, blobs, events and a live query at once over the socket on a real database server (`broker --test real_database`), and the vector database written to, killed and started again with its data (`supervisor --test vector_real`).
- **The SDK conformance suite** passes in full, on the stand-in and on a real database server.
- **Moved out of this file:** the Agents entries of 15 Nov are in [their own file](status/agents-2026-11-15.md).
- **Tests that run by default no longer hang on timing:** the stopped-rounds test bounds a round only to catch one that is stuck, the registry kill test kills after a set number of acknowledged writes per round, and the restart storm's zombie check runs on Linux only (it reads `/proc`).

## 2026-12-07 · Remote model providers: the rule at every turn, and what the wire tests hold

- **A session's remote model is checked at every turn** (`agents::turn_model`). `sessions.send` and `sessions.continue` look at the manifest of the app that owns the session as it stands then, so an app whose manifest loses `remote` gets no further turn on a remote model on the sessions it already has, from the app or from the window (`unknown_model`). Its sessions on local models go on, and so do the person's own.
- **The turn check refuses when it cannot decide.** A session that cannot be opened, a preset that cannot be read, and an app's session reached from the window when the app's manifest cannot be looked up are all refused. A model name of a provider model's shape (`<provider>/<id>`) that no local model has counts as remote whether or not a provider lists it at that moment, so a provider that is disconnected and connected again, or lists its models again, opens no gap.
- **A grant recorded as revoked allows nothing at once,** also when its row could not be removed from `registry.db`. It used to answer Allow until the next start. It stays listed, so revoking it again removes it.
- **A key the provider quotes in its model list is never saved or shown:** a model whose id holds the key is left out, and the key is cut out of names.
- **Tested against a scripted provider** (`test-support`): redirects are never followed, a reply cut before its finish reason is an error, a quiet provider ends the reply, an `http` provider is not called through a proxy; and sessions on a remote model at the agents level (limits, a whole turn, tool calls). See [Remote model providers](status/providers.md).
- **Moved out of this file:** the provider entries of 6 Dec and 29 Nov to [Remote model providers](status/providers.md); linked folders (29 Nov) and the recovery kit on the wire (25 Nov) to [Identity](status/identity.md); connected apps and tool server connections (27 Nov) to [Connections](status/connections.md).

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Attachments are kept in memory** by the agents host and would not survive a restart. Chat's attach button is off in version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.
