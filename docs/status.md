# Engine status

Newest first. This file is the engine's status from now on. The history of each area, moved here from `isonomic-desktop/docs/architecture/<area>/status.md` at that repo's commit `eb30c136`, is in `docs/status/`:

- [Broker](status/engine-broker.md): the socket server and the wire interfaces (tokens, blobs, events, sql).
- [Agents](status/agents.md): agent sessions over the harness host.
- [Gateway](status/gateway.md): local models, the catalogue, downloads and the chat workers.
- [Registry](status/engine-registry.md): observed state, grants.
- [Engine core and supervisor](status/engine-supervisor.md): profiles, the lazy tier, the RAM gate.
- [Services](status/engine-services.md): the database, the cache, the vector database.
- [Packaging](status/packaging.md): bundled services and the app bundle.
- [Connections](status/connections.md): the person's tool servers, their sign-ins and tools.
- [Identity](status/identity.md): the person's Isonomic ID, apps' IDs and grants, the check on every call.
- [Problem reports](status/reports.md): the engine's own reports, the log ring, the shared crate.
- [Later modules](status/engine-later.md): reserved crates.

## 2026-12-05 · Chat V2: a project's connections

- **A project attaches connections.** `connections::Projects` keeps, per app and project name, the connections the project attached, and the project each agent session is in (`projects.json` in the Capsule directory, ids only; persist, then publish). A session in a project reaches only its project's ready connections; a session in no project reaches every ready one, as before. A fork stays in its source's project; a purge of an app's sessions leaves their projects. See [Connections](status/connections.md).
- **The connected-app tools are narrowed per session** (`connections::project_tools`): each call runs the harness's own tool over that session's view, so the specs and the policy are unchanged. `connection_act` still waits for the person's approval (`approvals.list`, `approvals.user_action`, `approvals.decide`), and the scope is read again when an approved call runs, so a connection detached meanwhile is not reached.
- **`agents::Parts.connections`** is now `Option<Arc<connections::Projects>>`; the `agents` crate depends on `connections`. `harness-tools` joins the workspace at the pinned harness rev (already in the lock).
- **Wire change needed, not made.** Nothing on the wire reaches this yet: the SDK has no call to attach a connection to a project or to put a session in one. Proposed for the SDK (needs-master): `sessions.create { …, project? }` (and `sessions.set_project { session, project? }`), and app-callable `projects.connections { project }`, `projects.attach { project, connection }`, `projects.detach { project, connection }`, `projects.forget { project }`, with a picker of connection ids and names for the app, since `connections.*` is shell only. Until then the engine API is the only way in.
- **Tests:** `connections::projects::tests` (scope, persist then publish, restart, detach, removed connections, refusals, fork and purge), and `agents/tests/project_connections.rs` end to end over two stand-in servers.

## 2026-12-04 · Robustness pass

- **The token key is linked into place whole.** It was written in place, so a crash mid-write left a short `secrets/token.key` that stopped every later start. Each create writes its own part file, so two at once agree on the one key on disk. The Capsule marker is now synced before its rename.
- **A recovery restore can be retried** after one that failed having stored its seed: it takes the next key generation with no kept seed. A fork kept before a restart is no longer overwritten by the next one.
- **Connections:** a tool server's or sign-in server's answer is refused as soon as it passes the cap, not after it is all read. Only the return carrying the sign-in's own `state` can end a sign-in, and a silent client no longer holds the page. A sign-in finishing after its connection was removed no longer keeps its credential. Tested.
- **Flaky tests:** stand-in programs are written by a child process, so a fork elsewhere cannot make them "text file busy". The connected-apps test waits for the first turn's title before scripting the next turn.
- **Review fixes:** the sign-in page reads each connection on its own, at most 16 at once, so silent clients hold neither the page nor the engine's descriptors; its tests run on the real clock with no wait to pass. A sign-in's credential is written on a blocking thread with no lock held, then deleted again if the connection was removed meanwhile. `Connections::sign_ins_done` waits for background sign-ins, and the connection tests wait on change events, not sleeps. `write_executable` lives in the new `test-support` crate.
- **Open, ported supervisor (needs approval):** a failed spawn leaves a service at Starting; the log pump stops at the first line that is not UTF-8.

## 2026-11-27 · Connected apps in chat sessions

- **Pins:** `SDK_REF` da00077, `INFERENCE_REF` 6f71866, the harness at ef14f17, as the SDK pins it. `UI_REF` stays 6e0c4a5.
- **Chat sessions get the connected-app tools** (`connections`, `connection_read`, `connection_act`, from `harness_toolkit::connected`) over the engine's connections. `connection_act` waits for the person's approval. See [Connections](status/connections.md).
- **`Connections::operations`** lists a connection's tools with their input schema and `reads_only` from the server's `readOnlyHint` (false when it says nothing).

## 2026-11-27 · Tool server connections

- **A new crate, `connections`,** keeps the person's tool servers and answers `connections.list`, `add`, `sign_in`, `remove` and `tools` for the shell (`connections::wire::Wire` behind `broker::Connections`). Each change of state is a `connection` event on the shell's status subscription. See [Connections](status/connections.md).
- **The conformance run** now uses the real connections in place of the in-memory stand-in.
- **Not yet:** the connected-app tools in chat sessions. They need the harness at ef14f17 (`harness_toolkit::connected`, `Connections::operations`), which comes with the SDK's repin. The code is ready for that change.

## 2026-11-27 · The model setup, and tools on local models

- **Pins:** `SDK_REF` 91c8d2a (connections, `models.catalogue`, `models.remove`), `UI_REF` 6e0c4a5, `INFERENCE_REF` 1e9c5c3 (tool calls on the local provider, and the 36-model catalogue with `publisher`, `about` and `min_ram_gb`), the harness at 077909e, as the SDK pins it.
- **`models.catalogue`** lists every chat and embedding model of the manifest, installed or not, with its state, a publisher and a Recommended or Not recommended label for this machine (`fits`, `fit_reason`). See [Gateway](status/gateway.md).
- **`models.remove`** deletes an installed model's file, unloading its worker first.
- **Tools reach local models**, through `models.stream` and agent sessions alike. See [Agents](status/agents.md).
- **The broker's connections seam:** `Services.connections` (`broker::Connections`) answers `connections.*`, and its changes go to the shell's status subscription as `connection` events, beside `service_status`. The engine passes `NoConnections` (every call `unsupported`) until the tool server connections land in the next pull request. The conformance run uses an in-memory stand-in (`agents/tests/conformance_support`), which reaches no server, for the SDK's connection checks.
- **`NoModels`** answers `models.catalogue` with an empty list and `models.remove` with `unknown_model`.

## 2026-11-25 · SDK_REF at the SDK's recovery kit merge

- **`SDK_REF`** moves from the recovery kit pull request's head (`1b7f2a5`) to its merge commit on the SDK's main (`ca0e4d8`). The SDK code is the same; only its CI files changed.

## 2026-11-25 · Identity: the recovery kit on the wire

- **The four calls** the SDK added (`identity.kit_export`, `kit_restore`, `kit_saved`, `kit_status`) are answered by the broker, for the shell only. `broker::Identity` has them, refused by default; `IdentityService` does the work off the runtime (`identity::kit_calls`).
- **Errors:** every refusal is `recovery_refused`, with the identity crate's fixed sentences. A word is named by its position, never by what was typed, and the kit is never quoted. A key store or disk failure is `identity_unavailable`. Nothing in the broker logs a call or a reply.
- **`kit_saved` before any export** is refused, as the interface says.
- **Through the whole engine** (`agents/tests/recovery_kit.rs`): export on one Capsule, a fresh Capsule with its own key store, wrong words, a mistyped word and a planted file refused, restore to the same ID with a new kit, and a new app approval working with grants from the restored ID.
- **A title no longer misses a prompt sent right after its reply** (`agents::model`). The title began listening for the person's next turn only once it started, so a prompt sent between the reply's end and the title's start went unseen, and the title held it for the whole quiet period. The title now also yields at once when a turn began after the reply it names. Found by `title_yields` failing on CI; a delayed title start reproduces it.
- **`SDK_REF`** points at the head of the SDK's recovery kit pull request (`1b7f2a5`) until it merges; it moves to the merge commit then. `UI_REF` follows that SDK commit's.

Older entries, 2026-11-16 and 2026-11-17: [Engine status, early November](status/engine-2026-11-early.md).

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Attachments are kept in memory** by the agents host and would not survive a restart. Chat's attach button is off in version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.
