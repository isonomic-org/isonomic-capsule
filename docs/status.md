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
- [Account](status/account.md): signing in with an email code or through the browser, and the account this computer keeps.
- [Wallet](status/wallet.md): the person's account shown as a wallet, and the check that the person is present before money moves or keys change.
- [Automations](status/automations.md): local automations, their schedules and runs.
- [Settings](status/settings.md): what the window and each app keep by key, and which of the window's settings the engine can serve.
- [Key, microphone and typing](status/senses.md): the helper's three jobs for dictation, and what still needs a real Mac.
- [Vault and later modules](status/engine-later.md): the secret store, and the reserved crates.
- [Device network and compute mesh](status/devices.md): the person's other devices, what each may do here, and where a model should run.
- [Backup and restore](archive.md): saving a whole Capsule as encrypted packs and restoring it on another computer, and [the backup interface](backup.md) the engine serves over it. The format is a draft.
- [13 Dec](status/later-2026-12-13.md), [9 Dec, later](status/later-2026-12-09.md), [9 Dec, earlier](status/earlier-2026-12-09.md), [7 and 8 Dec](status/earlier-2026-12-08.md) and [earlier entries](status/earlier.md): older entries, moved out of this file.

## 2026-12-25 · "Only this device" from Settings

- The window can turn and read the switch, test or change a provider, read remote usage; each turn is sent as `remote_state`. Before, only `ISONOMIC_REMOTE_MODELS` at start could set it. Tested on Linux. See [Remote model providers](status/providers.md).

## 2026-12-25 · The backup interface, and SDK b568471

- `SDK_REF` moves to b568471 (the shell-only `backup` interface). The harness revision is the same.
- New crate `backup` serves `backup.get`, `configure`, `now`, `snapshots`, `restore` and `restore_cancel`, with `backup_change` events and progress. Saves run while the engine runs, pausing the apps' database and the vector store; backups run on their own as set; a fetched restore goes in place at the next start. The key is kept in the key store, and a copy beside the snapshots is sealed for the person's recovery kit, so a computer the kit is restored on can open them. Folder destinations only. Tested on Linux with made-up data. See [the backup interface](backup.md).
- `archive`: a folder lists its Capsules and every snapshot, a snapshot is read by its number, saves and fetches report progress, a fetch stops when asked, and a save reads a copy of the open registry.

## 2026-12-24 · Backup and restore of a whole Capsule, as a draft

- New crate `archive`: saves a stopped Capsule as encrypted packs at a destination and restores it on another computer, which keeps its own Isonomic ID. The format is not fixed, and the engine does not use the crate yet. Tested on Linux with made-up data. See [Backup and restore](archive.md).

## 2026-12-24 · SDK 7f50671

- `SDK_REF` moves to 7f50671 (settings pages as plain data). No wire change and no engine change; the harness revision is the same. The engine already let the only computer of an account sign out without a saved recovery kit, as the SDK now says.

## 2026-12-24 · Broker: only the window's socket carries the shell

- As the SDK's `docs/interfaces/apps.md` says. **A call without a token on the engine socket is now refused**, so a window that still connects there must move to the window socket with this engine. See [Broker](status/engine-broker.md).

## 2026-12-24 · Account: a wallet brings a new computer in, in test builds

- A test build can sign in with a wallet whose account is on a chain on this computer (`ISONOMIC_TEST_CHAIN`). `ID_REF` moves to 03e3884. See [Account](status/account.md).
- A test build signs a new computer in to the account a wallet already has. Every build lists the computers in the account and answers whether there is a passkey. `ID_REF` moves to 2e75111. See [Account](status/account.md).

## 2026-12-24 · A socket for the window

- The engine also listens on `run/window.sock`, served as `run/engine.sock` is, so a window that connects to either is answered. Built on SDK 743bdb1. See [Broker](status/engine-broker.md).

## 2026-12-23 · Key, microphone and typing for dictation

- **Senses (new crate `senses`):** a key that works in every app with its press and release, the microphone as 20 ms frames of 16 kHz sound, and text put at the cursor of the app in front through the clipboard, which is given back. `examples/dictate` joins it to the speech runner and the text rules into one whole dictation; the engine does not use it yet. Tested with stand-ins only; **nothing has run on a real Mac or with a real speech model yet**. See [Key, microphone and typing](status/senses.md).

## 2026-12-23 · Built on SDK 654392c, harness beefcda and identity baf8e07

- Answering a question, an ask card or a component action now needs the person's token from the window. See [Agents](status/agents.md) for what the window and apps must send, and what is not served yet.

## 2026-12-23 · Account: signing in with a wallet, and signing out, in test builds

- A test build also signs the person in with their own wallet, on a page it serves on 127.0.0.1, and signs them out without a recovery kit. An ordinary build does neither. See [Account](status/account.md).

## 2026-12-23 · Account: signing in with an email code, in test builds

- The window can sign the person in with an email code, against a stand-in service on the same computer. Only a build with the `test-sign-in` feature can; an ordinary build has no such service and refuses one. See [Account](status/account.md).

## 2026-12-23 · The components text an app sends reaches the model

- **Agents:** what an app says of the components it draws (`components` on `sessions.create`) is in the model's system text, over restarts and in branches. See [Agents](status/agents.md).

## 2026-12-23 · Connections: a server that goes away shows as failed, and is tried again

- A tool server that stops, or a remote one that is away, is failed with the reason and tried again by itself, less and less often. See [Connections](status/connections.md).

## 2026-12-23 · Settings: values kept by key, model settings, and what the window can count on

- **Settings (new crate `settings`):** the engine's side of the SDK's `settings` interface: one JSON value per key for the window and for each app, in `registry.db` (schema step 9, no format change), with a live feed per scope. Not on the wire until `SDK_REF` moves. [Settings](status/settings.md) lists every setting the window shows and whether the engine serves it.
- **Gateway:** a provider can be changed in place; the person's switch for remote models is kept over a restart and follows the SDK's rules (`remote_disabled`, models stay listed, a cut reply ends as cancelled); a download that fills the disk gives the space back. See [Remote model providers](status/providers.md) and [Gateway](status/gateway.md).

## 2026-12-23 · Account sign-in: the browser flow, the wallet in the key log, the account kept

- **Account (new crate `account`):** the person signs in on a web page, by an email code or a wallet of their own; the engine gives the page to open, takes the browser's return on its loopback page, checks the wallet's signature against this computer's Isonomic ID, links the wallet in the ID's key log and keeps the account across restarts. **Identity:** `Person::link_wallet` adds the entry with the identity library's version 1 binding, spending one rotation key and committing a fresh one. **Connections:** a sign-in's return can be held unanswered until it is checked (`Loopback::returned`); tool servers' sign-ins are as before. Tested against a stand-in page only. No wire interface yet, no page address set, and joining a second computer to one account waits for the identity library's join rule. See [Account](status/account.md).

## 2026-12-23 · Chats across restarts, checked on the engine's own program

- **Agents:** a test runs the engine's program three times on one Capsule, stopped once and killed once in the middle of a reply: chats, titles, history and the conversation the model reads are all kept. No engine change was needed. See [Agents](status/agents.md).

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
