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

## 2026-12-06 · One storage layer for the registry; SQLite off the runtime

Ranks 1 and 2 of the architecture review. Detail in [Registry](status/engine-registry.md).

- **`registry::Store` is the one way into `registry.db`.** It owns every table's definition, the schema version (`PRAGMA user_version`) and the settings: write-ahead logging, `synchronous=FULL`, foreign keys on, a five second busy timeout on every connection. The service table had no busy timeout before.
- **SQLite runs on the store's own threads:** one writer, two readers. Sessions, approvals, service state, stored files' rows and the ID's resources all go through it. Session calls await the answer; calls that cannot await hand their worker's other tasks on before they wait.
- **The start-up check finishes what a crash interrupted** before it judges the file: a commit cut short is rolled back, and commits in the write-ahead log are read. It used to read the main file alone, which could set a recoverable registry aside.
- **`connections.json` survives a power cut:** part file, sync, rename, folder sync (`capsule_core::durable`). It was renamed without a sync and could come back empty.
- **Not a format change.** A Capsule from 0.9.0 is adopted as it is, and still opens in 0.9.0 afterwards.

## 2026-12-06 · Broker, model stream and lifecycle fixes (review ranks 3 to 5)

- **Broker.** A reply too large to frame is answered with an error for the same request (`too_large`); it used to end the writer and leave the client waiting on an open socket. An event too large to frame closes the connection, so its subscriber sees it. `system.subscribe` listens before its snapshot and forwards only after its reply is queued. Subscriptions that ended are forgotten at the next request. (The grants lock that a panic could poison is gone with the registry's storage layer, below.)
- **Model streams.** A stream that ends with no finish reason is a transient error (`model.ended`), never a complete reply, and a failure part way is transient too, so the host tries the step again. `models.stream` ends such a reply with `stop: error`. Token counts are still chunk counts: the inference provider reports no usage.
- **Lifecycle.** SIGTERM and SIGINT are handled from the engine's first line, and the tier start runs beside the wait for a stop. Shutdown order: no new connections (open ones are still served), the agents host, the model workers, the services by tier, the socket file. The single-engine lock is held to the end.
- **Nothing starts again on an open connection.** Every agents call passes a gate that the shutdown closes: it waits for the calls in flight, then the host cancels its turns and writes them down, and every later call is refused. The gateway refuses to make a worker once it is stopping, and a call that already had its worker stops it again and is refused (`model_unavailable`).
- **Every step has a limit:** the agents host 10 s, the model workers 30 s, a start still running 30 s, the services 60 s. A step still going at its limit is logged (`shutdown: … did not finish in N s; going on without it`) and the next one runs, so the socket file is always removed. A start that has not settled at its limit is given up, and what it started is stopped; the ported supervisor is unchanged. A child left behind by a step that ran out of time is ended by its guardian when the engine exits.
- **Tests:** one regression test per fix, among them: a worker running, or starting, at the gateway's shutdown is stopped and no later stream starts one; a stopped accept loop refuses new connections and serves the open ones; each stuck shutdown step, on a paused clock; the stop during a slow start now checks the services' processes, the socket file and the lock, not the log alone. A scripted model server in `test-support`.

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

## 2026-11-17 · Identity: the recovery kit, engine side (no wire calls yet)

- **The kit document** (`identity::kit`, format `isonomic-recovery-kit`, version 1) is JSON holding:
  - the ID and when the kit was made;
  - `recovery`, a 16-character fingerprint of the recovery key;
  - the person's key log, each signed entry in hex;
  - `check`, the SHA-256 of the rest.
  A document that is not a kit, is newer, fails its check, or whose log does not verify is refused, in plain words.
- **The words are not in the file** (the orchestrator's decision). Export gives them beside the document, for the person to write down on paper; version 1 has no printing. Restore needs both, so a found file alone gives nobody the ID.
- **The words never reach** the engine's log, a problem report or an error message:
  - a refusal names a word by its position, never by what was typed;
  - the export and restore results' debug print hides the words.
- **The words** (`identity::words`) use the standard 24-word encoding of 32 bytes, with an 8-bit checksum. The standard 2048-word English list is bundled (`recovery_words.txt`) and pinned by its published SHA-256, and the standard's own vectors pass. A wrong count, an unknown word, or a mistyped or swapped word is refused before any key work; case and spaces are ignored.
- **Export** (`IdentityService::kit_export`) needs `person_asked`. It reads the seed from the key store, records `exported_at` in `identity/kit`, and logs `identity: recovery kit exported`, never the seed.
- **Restore** (`IdentityService::kit_restore`):
  - **checks:** the document verifies, the words' checksum holds, and the words derive the recovery key that the log's last entry commits to;
  - **new keys:** new device keys and a new recovery seed go in this Mac's key store, under the next generation (`identity/keys`);
  - **the entry:** one entry signed by the kit's recovery key retires every old signing key and commits the new keys. The ID does not change.
  - **the kit is spent:** a rotation key is used once, so the old kit cannot restore again from the new record. The restore returns a new kit, and `saved_at` is cleared until the person saves it.
  - **what the person is told:** the restore's `note` says the ID is back, that the kit used (with its date) is spent, to save the new kit and then destroy the old one, and that changes the old Mac made after the kit's date are set aside. The engine logs the same, without the words.
  - **one limit:** "spent" can be told only from the newer record. A spent kit used on yet another empty Mac still restores, making another fork, since that Mac knows nothing newer. That is why the person is told to destroy the old kit.
- **Where a restore is allowed:**
  - on a Capsule with no ID, always;
  - on a Capsule with an unused ID (no approved app, session or stored file), only with `replace_unused`. The old ID is moved to `identity/replaced-<stamp>/`, never deleted;
  - otherwise it is refused, and nothing changes.
- **An older kit,** exported before a later device rotation, still restores: device rotations cannot change the recovery commitment. Its entry then parts ways with the lost Mac's longer log. The library never resolves a fork: on the new Mac the restored log stays in force, and the longer one, if it turns up, is kept in `identity/forks/` and never adopted.
- **The resource records** are now cached by owner, so a new ID reopens them.
- **Checked** (`crates/identity/tests/kit.rs`, in-memory key stores, one per Mac):
  - export, then a fresh Mac, then restore: the same ID; the old signing keys are no longer current, and a new one is;
  - a new app's approval passes the check, and the kit's saved flag works;
  - the spent kit is refused;
  - refused plainly: wrong or swapped words, another kit's words, a damaged document, not a kit, a Capsule with apps, an unused ID without `replace_unused`, and export with no ID;
  - with `replace_unused`, an unused ID is set aside;
  - an older kit restores after a device rotation, and the lost Mac's log becomes a fork at entry 1;
  - **planted words:** after export, restore and refusals, no two words of either kit in a row appear in the document, the log ring, a refusal or a debug print, and a mistyped word is never echoed.
- **Not yet:** the wire calls (`identity.kit_export`, `kit_restore`, `kit_saved`, `kit_status`) wait for the SDK request. The broker will map these refusals to the new `recovery_refused` code.

## 2026-11-16 · Identity: approving the same app again signs nothing

- **The fault the Mac found** (build 0.9.0-143, the self-check's link run). On a scratch Capsule's second start, the window approved Chat again, as every launch does, and the engine answered `identity_unavailable`: "Your computer's key store didn't let Isonomic make your ID (no such key)". So the window had no token for Chat, and Chat never mounted.
- **Why:** the engine's grant step opened the person's signing key before it checked whether the app already held the same grants. A scratch Capsule's in-memory keys are gone after its first run, so that open failed although nothing needed signing.
- **The fix:** the grant step reads the person's ID from the Capsule, and opens the signing key only when grants must be signed: a new app, or changed capabilities. Approving the same app again, on any Capsule, no longer touches the key store at all. On a real Mac with an unsigned build, this also spares a keychain access at every launch.
- **When signing is needed and the key is not there,** the engine now says so plainly instead of the misleading "didn't let Isonomic make your ID": "Your computer's key store doesn't have the key that signs for your Isonomic ID (…), so Isonomic can't approve a new app with it. Nothing was changed." The wire code is unchanged.
- **Checked** (the engine on an empty in-memory store, as a restart leaves it):
  - the same ID is read from the Capsule;
  - the same approval succeeds;
  - Chat's data calls pass the check;
  - a new app's approval is refused with the plain message.

## 2026-11-16 · Engine core and broker: a damaged registry is set aside; the socket under hostile input

- **A damaged `registry.db` no longer stops the engine.** Before anything opens it, the engine runs SQLite's `quick_check` (`registry::check`). The check opens the file read-only and immutable, so it writes nothing and leaves `-wal` and `-shm` as they were.
- **When the file fails the check,** it is moved whole, never deleted, into the Capsule's `unreadable/` folder, as `registry-<UTC stamp>.db` with its `-wal` and `-shm` beside it. The engine then starts with an empty registry and logs plainly what that means:
  - apps must be approved again;
  - their data in the database and their files are kept;
  - the chats from before stay in the set-aside copy and are not shown.
  Re-approval gives an app the same token, since tokens are derived from `token.key`.
- **The socket under hostile input** (`crates/agents/tests/wire_fuzz.rs`). The test engine is sent:
  - random bytes before any greeting;
  - lengths of 0, 1, just over the limit and `u32::MAX`;
  - a frame cut short and held open, and a connection that never greets;
  - JSON nested 100,000 deep;
  - 400 client requests from the SDK's frozen fixtures, mutated on four connections at once (flipped bytes, cut short, spliced junk, huge values).
  The engine never panicked, answered at least nine in ten of the mutated requests (every frame with an intact length is answered), and a well-behaved client kept getting answers throughout. It is seeded, so every run sends the same input.
- **Checked:**
  - a healthy or missing registry is left alone, and the check touches nothing;
  - a damaged one is moved aside byte for byte with its `-wal`;
  - a path with spaces, `#` and `%` is checked where it is;
  - stamps read as UTC;
  - the fuzz run above.

## Known limitations of version 1

- **Same-user trust on the engine's socket.** The socket is user-only (0600, in a user-only folder), and a caller with no token is the shell. So any program running as the same user can do what the window can: read every app's data and sessions, grant apps, stop the engine. Other users on the Mac cannot. Most desktop apps share this limit. Tokens for the shell itself are planned for Milestone 4.
- **A full disk is refused as `too_large`**, with a plain message giving the space needed and free. A code of its own waits until after version 1.
- **Attachments are kept in memory** by the agents host and would not survive a restart. Chat's attach button is off in version 1.
- **Until the person has an Isonomic ID, apps are held by their manifests alone.** The person's grants are checked on every data call once the ID exists (first run makes it before any app opens). Off the Mac, where no ID can be made, the manifests are all there is.
- **The Isonomic ID's recovery key is on the same Mac** until the recovery kit exists (isonomic-id issue 14). Its seed waits in the login keychain for the kit to show it to the person, so for now it does not help if the Mac is lost. The ID never has to be made again for it.

New entries go at the top of this file, naming the area; older ones move to their area's file when this one nears 20 KB. The spec stays in `isonomic-desktop/docs/architecture/`.
