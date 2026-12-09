# Identity status

Newest first. The person's Isonomic ID (R7), apps' IDs and grants, and the check on every app call. Moved here from `docs/status.md`.

## 2026-12-09 · Revoked grants stay revoked; a schema stays with its first app

- **The revoked grants list fails closed.** `AppIds::revoked` is now an error, never an empty list, when `identity/revoked` cannot be read or has a line that is not a grant id (no file still means none revoked). While it is so, no app data call is allowed (`identity_unavailable`) and no linked folder, kit switch or remembered approval is honoured; the engine logs why. Revoking, or changing an app's grants, adds to the list only when it reads whole, so it is never replaced by a shorter one.
- **A schema record stays with the app that first recorded it.** A schema another app's space holds is refused (`IdentityError::SchemaTaken`, `resources::RecordError::Taken`) before anything is recorded or issued; a schema listed by a reader before its owner is granted is still claimed by its owner.
- **An approval never outlives its grant.** An answer that comes after the person revoked the grant it was asked under allows nothing, and is not carried over to a grant made later on the same scope: that grant asks again. "Always" renews only a grant that is not revoked, so a revoked grant, also one whose row could not be removed, comes back only when the person grants it again in the shell.
- Tests: `identity/tests/revoked_list.rs`, `apps.rs`, `permissions_revoke_fails.rs`.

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

Older entries: [identity-earlier.md](identity-earlier.md).
