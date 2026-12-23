# Engine status

Newest first. This file is the engine's status from now on. The history of each area, moved here from `isonomic-desktop/docs/architecture/<area>/status.md` at that repo's commit `eb30c136`, is in `docs/status/`:

- [Broker](status/engine-broker.md): the socket server and the wire interfaces (tokens, blobs, events, sql); older entries in [earlier 9 December](status/engine-broker-2026-12-09.md), [16 November to 6 December](status/engine-broker-2026-11.md) and [its earliest file](status/engine-broker-earlier.md).
- [Agents](status/agents.md): agent sessions over the harness host.
- [Gateway](status/gateway.md): local models, the catalogue, downloads and the chat workers; older entries in [its earlier file](status/gateway-earlier.md).
- [Remote model providers](status/providers.md): providers connected with the person's own key.
- [Registry](status/engine-registry.md): observed state, grants.
- [Engine core and supervisor](status/engine-supervisor.md): profiles, the lazy tier, the RAM gate.
- [Services](status/engine-services.md): the database, the cache, the vector database.
- [Service tiers](status/engine-tiers.md): lazy services, and services that declare what they need.
- [Packaging](status/packaging.md): bundled services, the app bundle and its notice; older entries in [its earlier file](status/packaging-earlier.md).
- [Connections](status/connections.md): the person's tool servers, their sign-ins and tools; older entries in [its earlier file](status/connections-earlier.md).
- [Identity](status/identity.md): the person's Isonomic ID, apps' IDs and grants, the check on every call.
- [Identity, earlier 9 Dec](status/identity-2026-12-09.md), [17 to 29 Nov](status/identity-2026-11.md) and [16 Nov and earlier](status/identity-earlier.md): its older entries.
- [Sandbox](status/sandbox.md): local agent sandboxes and `run_command`.
- [Problem reports](status/reports.md): the engine's own reports, the log ring, the shared crate.
- [Memory](status/memory.md): the memory store in `registry.db` and the engine's side of the memory interface.
- [Account](status/account.md): signing in through the browser, and the account this computer keeps.
- [Automations](status/automations.md): local automations, their schedules and runs.
- [Settings](status/settings.md): what the window and each app keep by key, and which of the window's settings the engine can serve.
- [Vault and later modules](status/engine-later.md): the secret store, and the reserved crates.
- [Device network and compute mesh](status/devices.md): the person's other devices, what each may do here, and where a model should run.
- [9 Dec, later](status/later-2026-12-09.md), [9 Dec, earlier](status/earlier-2026-12-09.md), [7 and 8 Dec](status/earlier-2026-12-08.md) and [earlier entries](status/earlier.md): older entries, moved out of this file.

## 2026-12-23 · Connections: a server that goes away shows as failed, and is tried again

- A tool server that stops, or a remote one that is away, is failed with the reason and tried again by itself, less and less often. See [Connections](status/connections.md).

## 2026-12-23 · Settings: values kept by key, model settings, and what the window can count on

- **Settings (new crate `settings`):** the engine's side of the SDK's `settings` interface: one JSON value per key for the window and for each app, in `registry.db` (schema step 9, no format change), with a live feed per scope. Not on the wire until `SDK_REF` moves. [Settings](status/settings.md) lists every setting the window shows and whether the engine serves it.
- **Gateway:** a provider can be changed in place; the person's switch for remote models is kept over a restart and follows the SDK's rules (`remote_disabled`, models stay listed, a cut reply ends as cancelled); a download that fills the disk gives the space back. See [Remote model providers](status/providers.md) and [Gateway](status/gateway.md).

## 2026-12-23 · Account sign-in: the browser flow, the wallet in the key log, the account kept

- **Account (new crate `account`):** the person signs in on a web page, by an email code or a wallet of their own; the engine gives the page to open, takes the browser's return on its loopback page, checks the wallet's signature against this computer's Isonomic ID, links the wallet in the ID's key log and keeps the account across restarts. **Identity:** `Person::link_wallet` adds the entry with the identity library's version 1 binding, spending one rotation key and committing a fresh one. **Connections:** a sign-in's return can be held unanswered until it is checked (`Loopback::returned`); tool servers' sign-ins are as before. Tested against a stand-in page only. No wire interface yet, no page address set, and joining a second computer to one account waits for the identity library's join rule. See [Account](status/account.md).

## 2026-12-23 · Chats across restarts, checked on the engine's own program

- **Agents:** a test runs the engine's program three times on one Capsule, stopped once and killed once in the middle of a reply: chats, titles, history and the conversation the model reads are all kept. No engine change was needed. The components text an app sends for the model still waits for the SDK and harness version move (`docs/requests.md` R8). See [Agents](status/agents.md).

## 2026-12-13 · Agent sandboxes: the engine's side, apart from the sandbox library

`run_command` and the per-session workspaces, behind `ISONOMIC_AGENT_SANDBOX=on`, now run through one contract, `crates/sandbox-link`; the OS backends live in the sandbox library, which the engine links as a pinned crate once it is published. Design: [sandbox.md](sandbox.md). Detail: [Sandbox](status/sandbox.md).

- **The engine owns** sessions, approvals, grants, each session's workspace and its cap (1 GiB or 100,000 entries), where commands run, and the run log (`<capsule>/agents/runs.jsonl`, written before anyone is told, no output kept).
- **A supervisor** starts and restarts long-lived sandboxes, one per owner, on the services' backoff and breaker, and stops a session's with it (issue #131, the engine's part).
- **Commands on another device** go to that device's engine, which checks the asking device and runs them in its own sandbox and workspace; the person approves here.
- **Not yet:** the sandbox library is not published, so no build links it and no command runs (`sandbox_link::platform()` says why); no device network carries a run to another device; the built-in chat preset does not list `run_command`.

## 2026-12-13 · Local connectors: sandboxed local servers, connections per app, secrets kept on Linux, servers' own notices and resources

- **Connections:** a local tool server runs sandboxed. It reads the system's folders and what its command line names, writes only a private home in the Capsule, and opens no Unix socket. It can be kept off the network. Where the sandbox cannot be applied, it is not started. Each app's sessions reach only the connections its approved manifest names by catalogue key; the shell's reach all. A server's tool-list changes, resource updates and questions to the person (when the engine is given someone to ask) are acted on, resources can be listed, read and subscribed to, and the catalogue can be listed with each entry available or coming soon. No wire change: the catalogue call, sandbox settings and questions to the person need SDK interface changes. See [Connections](status/connections.md).
- **Vault:** on Linux, secrets are kept in the desktop's secret service over the session bus, so sign-ins and keys last across restarts; where none answers they are in memory for the run, said once in the log. See [Vault and later modules](status/engine-later.md).

## 2026-12-13 · Local automations: schedules on the registry, one step type

- **Automations (new crate):** an app's agent runs started by the engine on a cron schedule in a named time zone, an interval, one time, or by "Run now". Automations and the ledger of their runs are two new tables in `registry.db` (schema step 8, no format change). A fire is started once; fires missed while the computer slept get one catch-up run for the newest (or none, by choice); never two runs of one automation, at most two at once. The one step type, an agent run, is a session of the automation's app made through the agents interface, so every check of the app's own call applies; an approval or a question nobody can answer stops the run as blocked. Runs cut off by a stop are marked interrupted. No wire interface yet. See [Automations](status/automations.md).

## 2026-12-13 · Memory: the store in `registry.db`, and who reaches which memory

- **Memory (#18, part):** new crate `memory`. Memories and their kept revisions live in `registry.db` (schema step 7, no format change); the store has the calls and rules of the harness's memory store and resolver and is held to the harness's contract for them, row for row. A delete takes every revision and salt at once and leaves no trace of the text in the files; purging sessions leaves memory. `Memories` is the engine's side of the memory interface: the shell reaches every memory, an app its own and, with the person's grant, the user's; list in pages, search, get, the person's add and edit, forget, reset of one place, resolve, and a feed of committed changes per caller. No wire change yet: the SDK has no memory calls. See [Memory](status/memory.md).

## 2026-12-13 · Device network and compute mesh: the access list, the device door, the planner

- **Devices (new crate `devices`):** which of the person's other devices may do what at this engine (roles `control`, `approve`, `models`; `approve` not given yet), for which apps' sessions; empty by default, one way, suspended after 30 days unseen, written to `registry.db` before it is published; and the device network settings (connections off by default, up to four rendezvous servers, stay awake), with when the network socket may be open. **Broker:** serves any byte stream; `DeviceDoor` serves streams from another device under a limit of its own, never as the shell, refusing app tokens and, for now, every call. **Planner (new crate `mesh-plan`):** pure placement of a whole model on one of the person's devices: filter, fit, score, pins, the session's host; property tests. Nothing calls them yet: the wire, transport, device record and remote caller they need are listed in [Device network and compute mesh](status/devices.md). No wire change.

## 2026-12-13 · Where the engine stands: features and review findings

One table of the engine's remaining features and of the 40 findings of the review of 8 Dec ([its list](qa/2026-12-08-review.md), QA-15 to QA-26 in [its second file](qa/2026-12-08-gateway-identity.md)), each with its state and the change that closed it. "This change" is the one that added this entry.

| Item | State | Change |
|---|---|---|
| `system.retry` for a degraded service | done | [#144] |
| Connector catalogue: lookup by key, auth profiles | done | [#148], [#155] |
| Catalogue: event-stream transport, regional and account addresses | done | [#158] |
| Catalogue: work and docs, developer and data, analytics, meetings and money, finance and science | done | [#148], [#159], [#173], [#177], [#178] |
| Catalogue: a token entry and two more servers the window offers | done | this change |
| Catalogue: servers that need an app registered with their vendor | open: no registered client ids yet (`oauth-clients.json` is empty) | profile in [#155] |
| Tier 2: lazy services start on first use and hold their memory while starting | done | [#181], [#214], [#219] |
| Tier 2: a first caller for the vector database | open: no interface asks for it yet |  |
| Tier 3: services that declare what they need | done; no service registered yet | this change |
| Grants: "ask first" for the tool kits, signed one-use approvals | done | [#186], [#189], [#190] |
| Grants: "ask first" on a plain app data call | open: needs the SDK (an answer meaning "ask the person", and a way to send the call again with the approval) | `docs/requests.md` R7.6 |
| Grants: budgets | open: needs the SDK (nothing in a manifest or on the wire states a budget, and no call carries a cost) | `docs/requests.md` R7.5 |
| Local agent sandboxes and `run_command` | in review: built on the current engine, checks pass | [#103] |
| Hardened app database privileges | done | [#127], [#168], [#171] |
| Hardened which schemas an app may list for reading | done | [#128], [#140] |
| Bounded events, connections, subscriptions and blob work | done | [#129], [#167], [#176], [#179] |
| Hardened sign-ins, downloads, service folders, files and approvals | done | [#136], [#161], [#162], [#163], [#164], [#165], [#166], [#170], [#204] |
| QA-01 · A second engine start and the running engine's registry | fixed | [#194] |
| QA-02 · Setting a damaged registry aside: crash safe, resumed | fixed | [#194] |
| QA-03 · Salvage past a long gap of deleted rows | fixed | [#194] |
| QA-04 · A slow grant write no longer holds up every connection | fixed | [#203] |
| QA-05 · Each unsubscribe ends only its own kind of subscription | fixed | [#203] |
| QA-06 · The token key's folder is synced | fixed | [#194] |
| QA-07 · A grant read error is reported, not taken as no apps | fixed | [#203] |
| QA-08 · A batch with transaction control is refused | fixed | [#195] |
| QA-09 · Statement limits; an abandoned call frees its connection | fixed | [#195] |
| QA-10 · A stale pid file never stops another program | fixed | [#202], [#208] |
| QA-11 · A deliberate stop ends a service's helpers | fixed | [#202] |
| QA-12 · A service's log lines are capped | fixed | [#202] |
| QA-13 · State changes write the registry off the runtime | fixed | [#202], [#208] |
| QA-14 · A poisoned restart lock is recovered | fixed | [#202] |
| QA-15 · A download cannot hang before its first byte | fixed | [#195] |
| QA-16 · Removing a model no longer races a chat on it | fixed | [#195] |
| QA-17 · A dropped model stream frees its slot | fixed | [#203], [#205] |
| QA-18 · Cancelling and restarting a download | fixed | [#195] |
| QA-19 · A continued download that fails its checksum starts over once | fixed | this change |
| QA-20 · A cancelled download's part file; space other downloads need | fixed | [#195] |
| QA-21 · One HTTP client per remote provider | fixed | [#203] |
| QA-22 · A local tool server's helpers end with it | fixed | [#203], [#205] |
| QA-23 · Recovery kit restores take turns and treat errors as in use | fixed | [#201], [#208] |
| QA-24 · Lines from a local tool server are capped | fixed | [#203] |
| QA-25 · The resources cache and writes in flight | fixed | [#201] |
| QA-26 · Unique part names, a locked kit status, no token left behind | fixed | [#201] |
| QA-27 · A lazy start reserves its memory | fixed | [#181], [#214], [#219] |
| QA-28 · A failed model start gives its reservation back | fixed | [#195] |
| QA-29 · `capsule.json` is written durably | fixed | [#194] |
| QA-30 · Reports saved at the same moment; part files swept | fixed | [#202] |
| QA-31 · Only real binaries are read as binaries | fixed | [#202] |
| QA-32 · A program for another system fails the architecture check | fixed | [#202] |
| QA-33 · The engine log reopens after a failed rotation | fixed | [#202] |
| QA-34 · Reservation limits under a second; a monotonic clock | fixed | [#202] |
| QA-35 · Ledger probes run outside its lock | fixed | [#202] |
| QA-36 · Killed writes leave no part files | fixed | [#194] |
| QA-37 · Linux builds of every bundled service, ARM and x86-64 | fixed | [#180] |
| QA-38 · Conformance checks the suite lacked | partly: most were added in the SDK and run here; the order of `system.subscribe` events, a fork that succeeds and `system.retry` still need a request to the SDK | [#207], [#211] |
| QA-39 · A service starts in its own data folder | fixed | [#202] |
| QA-40 · The connection pool stays within its limit | fixed | [#195] |

In this change:

- **Gateway:** a download that continued an earlier part and then fails its checksum starts over once, from nothing, in the same call (QA-19; [Gateway](status/gateway.md)).
- **Connections:** three more servers in the catalogue, one of them signed in to with a pasted token ([Connections](status/connections.md)).
- **Supervisor:** tier 3, a service that starts after the services it declares and is paused when one degrades ([Service tiers](status/engine-tiers.md)).
- **Docs:** the entries of 9 Dec that were here moved to [their own file](status/later-2026-12-09.md).

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.

[#103]: https://github.com/isonomic-org/isonomic-capsule/pull/103
[#127]: https://github.com/isonomic-org/isonomic-capsule/pull/127
[#128]: https://github.com/isonomic-org/isonomic-capsule/pull/128
[#129]: https://github.com/isonomic-org/isonomic-capsule/pull/129
[#136]: https://github.com/isonomic-org/isonomic-capsule/pull/136
[#140]: https://github.com/isonomic-org/isonomic-capsule/pull/140
[#144]: https://github.com/isonomic-org/isonomic-capsule/pull/144
[#148]: https://github.com/isonomic-org/isonomic-capsule/pull/148
[#155]: https://github.com/isonomic-org/isonomic-capsule/pull/155
[#158]: https://github.com/isonomic-org/isonomic-capsule/pull/158
[#159]: https://github.com/isonomic-org/isonomic-capsule/pull/159
[#161]: https://github.com/isonomic-org/isonomic-capsule/pull/161
[#162]: https://github.com/isonomic-org/isonomic-capsule/pull/162
[#163]: https://github.com/isonomic-org/isonomic-capsule/pull/163
[#164]: https://github.com/isonomic-org/isonomic-capsule/pull/164
[#165]: https://github.com/isonomic-org/isonomic-capsule/pull/165
[#166]: https://github.com/isonomic-org/isonomic-capsule/pull/166
[#167]: https://github.com/isonomic-org/isonomic-capsule/pull/167
[#168]: https://github.com/isonomic-org/isonomic-capsule/pull/168
[#170]: https://github.com/isonomic-org/isonomic-capsule/pull/170
[#171]: https://github.com/isonomic-org/isonomic-capsule/pull/171
[#173]: https://github.com/isonomic-org/isonomic-capsule/pull/173
[#176]: https://github.com/isonomic-org/isonomic-capsule/pull/176
[#177]: https://github.com/isonomic-org/isonomic-capsule/pull/177
[#178]: https://github.com/isonomic-org/isonomic-capsule/pull/178
[#179]: https://github.com/isonomic-org/isonomic-capsule/pull/179
[#180]: https://github.com/isonomic-org/isonomic-capsule/pull/180
[#181]: https://github.com/isonomic-org/isonomic-capsule/pull/181
[#186]: https://github.com/isonomic-org/isonomic-capsule/pull/186
[#189]: https://github.com/isonomic-org/isonomic-capsule/pull/189
[#190]: https://github.com/isonomic-org/isonomic-capsule/pull/190
[#194]: https://github.com/isonomic-org/isonomic-capsule/pull/194
[#195]: https://github.com/isonomic-org/isonomic-capsule/pull/195
[#201]: https://github.com/isonomic-org/isonomic-capsule/pull/201
[#202]: https://github.com/isonomic-org/isonomic-capsule/pull/202
[#203]: https://github.com/isonomic-org/isonomic-capsule/pull/203
[#204]: https://github.com/isonomic-org/isonomic-capsule/pull/204
[#205]: https://github.com/isonomic-org/isonomic-capsule/pull/205
[#207]: https://github.com/isonomic-org/isonomic-capsule/pull/207
[#208]: https://github.com/isonomic-org/isonomic-capsule/pull/208
[#211]: https://github.com/isonomic-org/isonomic-capsule/pull/211
[#214]: https://github.com/isonomic-org/isonomic-capsule/pull/214
[#219]: https://github.com/isonomic-org/isonomic-capsule/pull/219
