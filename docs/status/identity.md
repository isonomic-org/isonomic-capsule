# Identity status

Newest first. The person's Isonomic ID (R7), apps' IDs and grants, and the check on every app call. Moved here from `docs/status.md`.

## 2026-12-09 · Recovery kit: an export reads inside the lock; an unreadable registry says so

- **An export takes the kit's lock before it reads the ID and its seed** (`kit::kit_export`), so a restore setting this Mac's unused ID aside either comes first or waits: a kit is never given for an ID set aside meanwhile.
- **A registry that cannot be read** now refuses a restore with its own message, "Isonomic couldn't check this Mac's data, so nothing was changed. Try again in a moment." (`KitError::Unchecked`, `kit::app_data`), instead of saying the ID holds apps or chats. It still never lets the ID be set aside.
- **Tested:** `tests/kit_at_once.rs` (a restore started at a fixed point of an export runs only after it; the new message; a registry with a session is in use).

## 2026-12-09 · Recovery kit restores take turns; identity files are written safely at once

- **One restore at a time** (`kit::kit_restore`): a lock held from the checks on this Capsule (an ID here already, apps in use) to the last write. A second restore at once waits, then finds the ID the first restored and is refused ("This Mac already has an Isonomic ID"); before, both could append a recovery entry from the same seed, and one reply's new kit matched nothing on disk.
- **A registry that cannot be read counts as in use** (`kit::in_use`): only a Capsule with no `registry.db` at all is unused. A registry that is busy, damaged, missing a table or not a file refuses a restore that would set this Capsule's ID aside ("…with apps or chats. Nothing was changed."), where before any error read as unused.
- **The kit's status** (`identity/kit`: exported, saved) is read and written under the same lock, so an export and "I saved it" at once keep both.
- **Identity files** (key logs, grants, the kit status, the key labels) are written by `capsule_core::durable`: a part file under a name no other write uses, synced, renamed, the folder synced. Two writers of one file no longer share one `.part` name.
- **The resources cache** is cleared before and after each write, with a generation number: a row read while a write was under way is not kept after it commits (it could give a wrong refusal until the next write).
- Tests: `identity/tests/kit_at_once.rs`, `identity/src/resources_tests.rs`.

## 2026-12-09 · A session approval is not carried into a fork (#88)

- **Tested over the socket:** after one finished turn and an "allow for this chat" on a linked folder, the session is forked through `sessions.fork`, after the turn and before it. Each fork asks again for the same act on the same folder, holds no approval of its own, and `permissions.list` still names the one approval, in the session it was given in, where it still allows. No behaviour changed: a fork has a session id of its own, and approvals are held by session id.
- **The warm grant check's time:** `the_cost_of_a_grant_check` (release build, 100,000 rounds of four checks: allow, allow by a session approval, ask, deny) gives 52.6 µs a check in the first round of four and 1.14 µs a check after it, on an 8-core arm64 Linux machine (`cargo test --release -p identity --test permissions_warm -- --ignored --nocapture`). The reference laptop is not measured yet. That the warm check reads nothing from disk is `permissions_warm::a_warm_check_reads_nothing_from_disk`.
- **Invariant 4, stated in full:** a session approval for one scope never covers another scope (tool, action, folder or site), a fork, a session after purge, or the same scope after its grant is revoked. The property test (`identity/tests/permissions_property.rs`) now also revokes a folder's grant and links it again in its generated sequences: the revoked folder is denied to every session, and the folder linked again is asked about anew.
- Tests: `agents/tests/permissions.rs` (`a_session_approval_is_absent_in_a_fork_over_the_socket`), `identity/tests/permissions_property.rs`.

## 2026-12-09 · "Allow once" is a signed one-use approval

- **An "allow once" answer is signed.** When the person allows a kit call once through `approvals.decide`, the engine signs an approval of that one use with the person's key (`identity::permissions::Permissions::approve_once`): the person, the app, the act, the resource of the grant that asks first, that grant as the chain's last link, valid for five minutes by the engine's clock. It is read from the pending approval before the decision is given, held in memory by session and call, and kept once the host has verified the person's user-action token, else withdrawn. Each answer is its own hold, withdrawn by its own id, so a refused second answer (a double click) leaves the first. For a site under the web grant, the signed resource is the web grant's; the one site is bound by the hold. A restart forgets it: the person is asked again. "This session" and "always" are unchanged.
- **Acting on one** (`Permissions::act`, for a kit's service at the moment it acts): the check first; an allow needs no approval, and a deny is never rescued by one. On ask, the call's approval is taken, then one function verifies it (`id_check::verify_approval`) and records it as used, and only what it returns lets the check run again approved. So nothing acts on an approval that is not on disk as used. Any approval that fails asks again. Lock order: the permissions memory, then the approved apps' store, then the record of used approvals. No kit service in the engine acts on folders or sites yet, so nothing calls `act` outside its tests.
- **What these approvals do and do not protect.** The engine both signs and checks them. So they bind an approval to its exact action and resource, expire, cannot be replayed and leave a record; they give no protection against a compromised engine, which holds the key that signs them.
- **"Allow for this chat" stays a session approval** with no signed approval: the same act on the same folder or site, in that session, for the same tool ([kits deviation 3](../kits-deviations.md)).
- **The record of used approvals** keeps a row for a day past its approval's expiry, so a clock stepped back cannot bring a swept approval back, and is swept every 256 records as well as at open. A failed read is logged and still counts as used.
- **Not changed:** an "ask" on a plain app data call is still refused; retrying one with an approval needs the SDK first ([R7](../requests.md)). Grant budgets are not used yet.
- Tests: `identity/src/permissions/once_tests.rs` (each refusal: wrong caller, action, resource or chain, expired, revoked grant; a replay; no rescue from a deny; a restart between the record and the act; "allow for this chat" on the same folder or site only; acting interleaved with a revoke at fixed points), `identity/tests/approvals_used.rs` (the slack with a clock stepped back, the sweep every so many records), `agents/tests/allow_once.rs` (through `approvals.decide`).

## 2026-12-09 · Used one-use approvals are kept

- **A record of used approvals** (`identity::approvals::UsedApprovals`), in `registry.db` (`id_approvals_used`, schema step 5, added without a format change). `record` is one insert-if-absent: the call that inserts the approval's id may act on it, once; any other gets `Refused::Used`. The row is committed before `record` answers, so a use is on disk before anything acts on it. It implements `id_check::Approvals`, so `verify_approval` refuses an approval already used, also after a restart.
- **Rows are kept until the approval expires**, then swept when the record opens, by the engine's injected clock.
- **It fails closed.** When the record cannot be opened, read or written, `record` refuses (`Refused::Store`) and `is_used` answers "used": an approval is never allowed because its use could not be checked or kept.
- **What these approvals do and do not protect.** The engine both signs and checks them. So they bind an approval exactly to its caller, action, resource and grant chain, expire, cannot be used twice and leave a record; they give no protection against a compromised engine, which holds the keys that sign them.
- **Not used by anything yet.** Making approvals from the person's answers, and acting on them, comes next.
- Tests: `identity/tests/approvals_used.rs` (a second use, two threads racing on one approval, a restart, the sweep with a manual clock, a record that cannot be read or written, and `verify_approval` with this record accepting a signed approval once).

## 2026-12-09 · The identity library pin moves to b16468e

- **`ID_REF` is `b16468e`** (was `d39a507`), the commit R7 names. It brings signed one-use approvals (`id_grants::Approval`, `id_check::verify_approval`, the `id_check::Approvals` trait) for the "ask first" step, owner moves checked against both owners' consents (`id_core::transfer`), the recovery kit's 24 words (`id-recovery`) and chained streams with signed checkpoints (`id-stream`). The engine uses none of these yet; it builds and behaves as before, with no code change.
- **What changes underneath:** a key committed under both roles now signs as a recovery key (the engine always commits two different keys, so its logs are unaffected); appending to a log already at `MAX_ENTRIES` is refused with `TooLong` instead of on the next accept; an added key of the wrong length is `Malformed`. Version 1 bytes verify unchanged: the library's own `identities.rs` and `vectors.rs` pass in `identity/tests/library.rs` at the new pin.
- **Licence:** the library is now GPL-3.0-or-later. See [What the bundled programs' licences ask of us](../third-party-notices.md#the-identity-library).
- The later commits on the library's default branch add tests, fuzz targets and CI only, so `b16468e` stays the pin.

## 2026-12-09 · Revoked grants stay revoked; a schema stays with its first app

- **The revoked grants list fails closed.** `AppIds::revoked` is now an error, never an empty list, when `identity/revoked` cannot be read or has a line that is not a grant id (no file still means none revoked). While it is so, no app data call is allowed (`identity_unavailable`) and no linked folder, kit switch or remembered approval is honoured; the engine logs why. Revoking, or changing an app's grants, adds to the list only when it reads whole, so it is never replaced by a shorter one.
- **A schema record stays with the app that first recorded it.** A schema another app's space holds is refused (`IdentityError::SchemaTaken`, `resources::RecordError::Taken`) before anything is recorded or issued; a schema listed by a reader before its owner is granted is still claimed by its owner.
- **An approval never outlives its grant.** An answer that comes after the person revoked the grant it was asked under allows nothing, and is not carried over to a grant made later on the same scope: that grant asks again. "Always" renews only a grant that is not revoked, so a revoked grant, also one whose row could not be removed, comes back only when the person grants it again in the shell.
- Tests: `identity/tests/revoked_list.rs`, `apps.rs`, `permissions_revoke_fails.rs`.

## 2026-12-09 · A grant is judged under the current manifest; one "allow for this chat" per use

- **A permission grant is judged under the manifest current when it is made** (`identity::permissions`). The kit check and the folder link or web switch now happen under the permissions lock, the one a newly approved manifest narrows under, and the app's manifest is read again under it. A grant made while the shell approves a manifest without its kit is either dropped with the kit or refused (`capability_denied`); it never leaves the app holding a folder, a switch or web grants for a kit its manifest does not name. A revoke reads the manifest under the same lock. Lock order: the permissions memory, then the approved apps' store. Tested by interleaving a grant and an approval both ways at fixed points (`permissions/at_once.rs`).
- **"Allow for this chat" is kept once** per session, app, effect and scope: two tools with the same effect on the same folder or site leave one approval in `permissions.list`, so revoking it by its id ends it and the session is asked again.
- **Moved out of this file:** the entries of 16 Nov and before, to [Identity, 16 Nov and earlier](identity-earlier.md).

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
