# Identity status

Newest first. The person's Isonomic ID (R7), apps' IDs and grants, and the check on every app call. Moved here from `docs/status.md`.

## 2026-11-29 · Linked folders, grants and the permissions calls (#88)

- **The `permissions` interface is served** (`identity::permissions`): `grant`, `list` and `revoke` for the window, `list` for an app's own. A linked folder is a folder resource the person owns plus signed grants to the app (read; write marked "ask first"); web access is two grants; other kits are a switch (not asked, on, off). `permissions.request` is refused for everyone until a token for it can be minted (SDK open points).
- **Never linkable:** the Capsule directory, key stores, other apps' data, system folders, the home folder and what holds it answer `not_linkable` and write nothing.
- **The agents host checks these grants** (`agents::EngineGrants`): the identity check function over grants held in memory, so a warm check reads nothing from disk. Session approvals live in memory and go on purge. No kit tool is offered yet: the file service is #89.
- **Conformance passes with the permissions group on.** Deviations: `docs/kits-deviations.md`. The check's cost: `cargo test --release -p identity --test permissions_warm -- --ignored --nocapture`.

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
- **The words are not in the file.** Export gives them beside the document, for the person to write down on paper; version 1 has no printing. Restore needs both, so a found file alone gives nobody the ID.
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

## 2026-11-16 · Identity: a scratch Capsule keeps its keys in memory

- **`ISONOMIC_KEY_STORE=memory`** makes the engine use the identity library's in-memory stores for that run. The ID, its grants and the checks all work, and nothing is written to the keychain. It is for the window's self-check, which until now left four items in the login keychain on every run: two P-256 keys, the recovery seed and Chat's key.
- **It is honoured only on a scratch Capsule**, one whose `capsule.json` says `"scratch": true`. The engine never sets that marker and keeps it on every open. On a real Capsule the variable is refused, and the engine logs why: an ID made there would leave a key log whose keys are gone at the next start.
- **How the window knows.** The engine logs `keys kept in memory: scratch Capsule` before it starts serving. That log line is how the window learns which store is in use: `identity.get`'s answer is unchanged, with no wire field and no SDK change.
- **Checked:**
  - a scratch marker stays scratch across opens, and a real Capsule never becomes one;
  - the variable is honoured only on a scratch Capsule, and refused or ignored otherwise.

## 2026-11-16 · Identity: every app data call goes through the check (R7, step 4)

- **The broker asks the identity service about every call an app makes**, after the manifest's own checks (`proto::auth`) and before the call runs. A call becomes an action on a resource (`identity::check`):
  - `blobs.get` and `blobs.info` read the app's space; the other blob calls write it;
  - `sql.query` and `sql.subscribe` read the schema they run in; `sql.execute` and `sql.batch` write it;
  - `events.subscribe` reads the app's events; `events.publish` writes them;
  - agents calls that only look read the app's space; the rest write it;
  - unsubscribing, models and the shell's own calls are not checked.
- **Blobs and sessions are checked against their space.** Every version 1 grant covers whole spaces, so the answer is the same as for each one; they get records of their own once a grant can name one.
- **The decision** is the identity library's own check through its `ChainCache`. Each grant the app holds is tried as its own chain, and `VersionedWorld` moves with the directory and the revocations.
  - A denial answers `capability_denied` with the reason. An "ask first" answer is refused for now, until step 5.
- **The warm path reads nothing from disk.** An app's ID and grants, the revocations and resource records are held in memory, and dropped on any change.
- **Measured here** (release, 4 cores), per call:

| Call | First call | Warm |
|---|---|---|
| `blobs.get` | 268 µs | 1.35 µs |
| `sql.query` | 115 µs | 1.59 µs |
| `sessions.subscribe` | 4.3 µs | 1.29 µs |
| `sessions.send` | 4.1 µs | 1.28 µs |

  The first call per app verifies its chain once.
- **A Capsule from before step 3 keeps working.** An app with no grants yet gets them on its first call (off the runtime, since the key store may be asked), and the call is checked after. Shown at the service and by the older-Capsule fixture, whose Chat keeps working through the ID, the fill-in and the checks.
- **A revoked grant is refused after a restart**, with the reason.
- **Without the person's ID** (before first run's ID step, or off the Mac) the manifest's checks alone hold, as before R7. This is listed in the known limitations.
- Conformance 31 of 31 with the check on.

## 2026-11-16 · Identity: apps get an ID and grants from the person (R7, step 3)

- The design the orchestrator approved:
  - the person owns every resource;
  - each app has a space;
  - schemas and an app's events are resources, rows and topics are not;
  - app grants never expire, and end only by revocation.
- **On `apps.grant`, once the approval is recorded and before the reply,** the app gets:
  - **its own key log**, kind app, naming the person as its controller, with one Ed25519 key in the key store. The log is accepted into the directory, and `identity/apps/<app>.id` names it;
  - **its space**, its declared schemas and its events in the new `id_resources` table of `registry.db`;
  - **grants from the person**, each a one-link chain that cannot be passed on: read and write on its space, and read on each other app's schema its manifest lists. A schema listed before its owner is granted is recorded on its own, and claimed by the owner's space when it is.
- **A re-grant with the same capabilities keeps the grants.** A changed one revokes the old grants in `identity/revoked` first, then keeps the new ones in `identity/grants/<app>.grants`.
- **Tokens are unchanged:** the engine finds an app's grants by the app its token stands for.
- **Until the person has an ID, nothing is issued.** When the ID is made, every app approved before it gets its grants (`IdentityService::fill_in`). The engine also runs the fill-in in the background at start, for a Capsule whose apps were approved before grants existed. Off the Mac there are no IDs, so no grants; the manifest's checks still hold.
- `identity::world::decide` tries each grant an app holds as its own chain, through the library's `ChainCache`: the first that allows decides, then asking a person, then denial. Step 4 uses it on every data call.
- **Checked** with the library's own check function:
  - an app's ID names the person, stays the same across re-grants and restarts, and its log is kept;
  - the space grant allows read and write on the app's own schema and events, and nothing of another app's;
  - a listed schema can be read but not written;
  - a schema listed early is claimed by its owner;
  - the same re-grant keeps the grants, and a changed one revokes them, so an old grant no longer works and the new ones do;
  - the older-Capsule fixture's Chat gets its grants when the ID is made, a newly approved app gets them on approval, and Chat keeps working;
  - conformance 31 of 31.

## 2026-11-16 · Identity: the directory of accepted logs, kept (R7, step 2)

- `identity::directory::Logs` keeps every key log the engine accepts across restarts: the person's own now, and each app's and agent's from step 3 on.
- **It is the identity library's `Directory`, as it decides:**
  - a new log or a longer continuation is kept;
  - an older copy changes nothing;
  - a log that parts ways is refused as a fork.
- **Kept:** one file per identity in `identity/logs/`, named by the ID's digest, in the same line format as the person's log. The file is written before the directory in memory changes (persist, then publish), and every file is verified again at start. Logs are verified with the Ethereum binding checker, so a log with a binding verifies.
- **A fork is never resolved here.** The competing log is kept whole in `identity/forks/`, with where it parts and whether a recovery key signed it, and the known log stays in force. Showing it to the person needs a wire call that does not exist yet: the smallest would be a shell-only `identity.forks {}` listing `{ id, at, by_recovery }`, for after version 1's first-run step.
- **A kept log that no longer verifies** at start is moved to `identity/unreadable/`, never deleted. The engine's log says so.
- `Logs::version` goes up on every change, for step 4's `VersionedWorld`. `Logs` answers `KeyResolver` for grant checks.
- **Checked:**
  - a log is kept and comes back after a restart;
  - a longer one replaces it while an older copy changes nothing, and the version moves only on a change;
  - a fork signed by the recovery kit is refused, kept whole and listed, and the known branch stays after a restart;
  - a damaged kept log is set aside and said, and the others load;
  - a log with an Ethereum binding verifies;
  - the person's own log is in the directory.

## 2026-11-16 · Identity: the person's Isonomic ID at first need (R7, step 1)

- New crate `identity`, on the identity library at `ID_REF` `d39a507` (frozen at version 1, never changed from here). `identity.get` (shell only, isonomic-sdk #34, merged at `90eb83f`) answers the person's ID and whether that call made it; `identity_unavailable` carries the reason in plain words.
- **What is made, the first time the window asks:**
  - a P-256 signing key and a P-256 device rotation key, from the Mac key store: in the secure chip when the build may use it, else the login keychain, which an unsigned build always gets;
  - the recovery kit's 32-byte seed, kept in the login keychain. The recovery key is derived from it as the kit will derive it (the seed is the Ed25519 private key, RFC 8032) and committed in the first entry, since a key log never lets a recovery key be added later.
  - Then the key log is made, kind person. It is kept in `identity/person.log` in the Capsule, exactly as the library encoded it, and the ID is `did:iso:` and 64 hex characters, as the library gives it.
- **Every item is labelled for its Capsule** by a new `capsule_id` in `capsule.json`, made once and kept.
- **Order:** the seed is kept before anything commits to it, and the keys before the log names them. The log file is written whole and renamed into place. After a crash part-way, the next attempt uses what was kept.
- **Later calls read the Capsule's file and never touch the key store.** The key store is opened only to make an ID.
- **Off the Mac** (Linux, in CI and development), `identity.get` answers "Isonomic IDs are made with your computer's key store, and this computer has none Isonomic can use." Tests give the engine the identity library's in-memory store.
- **Checked:**
  - the ID is made once and read back by a later engine without the key store;
  - the log commits a device rotation key and the recovery key of the kept seed;
  - a crash before the log reuses the kept keys;
  - no key store and a refused keychain answer in plain words and write nothing;
  - a damaged record is refused and left as it is;
  - the derivation matches RFC 8032's own vector;
  - the older-Capsule fixture gets an ID on first open, then the same one;
  - conformance 31 of 31, `identity.stable` included;
  - the library's own `identities.rs` and `vectors.rs` are compiled here with this repo's lockfile and pass (`crates/identity/tests/library.rs`, reaching the frozen vectors through the `vectors` link at this repo's root);
  - the keychain code checked with clippy for both Mac targets.
- **No Ethereum binding at first run yet** (Omar decides). Adding it is one more entry where the ID is made, signed by the device rotation key.
