# The Capsule's data across builds

A Capsule is the folder where the engine keeps everything a person has: their apps' grants, their sessions, their models. A Capsule made by one build must open in every later build; 0.9.0 to 1.0.0 is the first such step. This page says what in it is versioned, and what a change to it requires.

On macOS it is `~/Library/Application Support/Isonomic/Capsule` (`ISONOMIC_CAPSULE_DIR` overrides it); on Linux, `~/.local/share/isonomic/capsule`.

## The marker

`capsule.json` at the root names the data format. The engine reads it before it opens anything else (`capsule_core::format::open`):

| The marker says | The engine |
|---|---|
| nothing (no file) | Writes format 1. A Capsule from a build before markers is format 1 by definition; `created_by` is then `unknown`. |
| this build's format | Opens it, and records itself as `last_opened_by`. |
| an older format | Runs that format's migrations in order, then moves the marker on. There are none yet: 1 is the first format. |
| a newer format | Refuses, in plain words, and changes nothing, so the newer build can still open it. |

```json
{
  "format": 1,
  "capsule_id": "3f9c0a7e1b2d4c5f8e6a7b9c0d1e2f3a",
  "created_by": "0.9.0",
  "last_opened_by": "1.0.0"
}
```

`capsule_id` is 32 random hex characters, made once and then kept. It labels what the Capsule keeps outside its folder, the keychain items of its Isonomic ID, so a moved Capsule keeps them and two Capsules never share them. It was added without a format change: a marker without it gets one on the next open, and older builds ignore it.

`"scratch": true` marks a throwaway Capsule, such as the window's self-check. Whoever makes the folder writes it, before the engine first opens it, as `{"format": 1, "scratch": true}`. The engine never sets it and keeps it on every open. Only a scratch Capsule may keep its ID's keys in memory (`ISONOMIC_KEY_STORE=memory`), so a real Capsule never ends up with a key log whose keys are gone. On a real Capsule the variable is refused and logged.

## What format 1 is

| Path | What | Versioned by |
|---|---|---|
| `capsule.json` | The marker. | itself |
| `registry.db` | SQLite: `grants` and `tokens` (each granted app and its token's digest), `sessions` and `session_events` (agent sessions and their logs), `blobs` (apps' stored files), `services` (observed service state). | The Capsule format, and within it the schema step in `PRAGMA user_version` (see "The registry's schema" below). |
| `session_events.schema` | Each logged event carries the harness's event schema revision (1 today). | The harness. Every later harness must read every revision earlier builds wrote; the fixture test below holds the engine to it. |
| `secrets/token.key` | 32 random bytes, made on first start, user-only. Apps' tokens are derived from it, and only their digests are stored. | Never changes. Replacing it would revoke every app's token. |
| `models/` | One file per model, named by the model library manifest's `file_name`. A model is installed when its file is there at full size. `<name>.part` is a download not yet finished; the next attempt continues it. | The manifest. A later manifest that keeps a file name reuses the file; one that renames it downloads the model again. |
| `blobs/` | One file per blob, named by its handle; its row is in `registry.db`. | The Capsule format. |
| `identity/person.log` | The person's Isonomic ID: its key log, one entry per line, each the signed envelope's bytes in hexadecimal exactly as the identity library made them. Written whole and renamed into place. | The identity library's frozen version 1 format (isonomic-id `vectors/v1`). New in 0.9 without a format change: a Capsule without it gets an ID the first time the window asks. |
| `identity/logs/` | Every key log the engine has accepted (the person's own, and later each app's and agent's), one file per identity named by its ID's digest, in the same line format. Verified again at every start. | The identity library's version 1 format. |
| `identity/forks/` | A log that parted ways with the accepted one, kept whole for the person to decide, with where it parts and whether a recovery key signed it in its name. Never switched to on its own. | The same. |
| `identity/apps/<app>.id` | Each approved app's Isonomic ID. Its key log is in `identity/logs/`; its key in the key store, labelled `capsule/<capsule_id>/app/<app>/signing`. | The identity library's format. |
| `identity/grants/<app>.grants` | The grants the person gave the app, one per line, each the signed grant's bytes in hexadecimal. Replaced whole on a changed approval. | The identity library's frozen grant format. |
| `identity/revoked` | Every grant revoked, by its ID in hexadecimal, one per line. Only grows. | The same. |
| `registry.db`, table `id_resources` | What the person owns, for the check: each app's space, schemas and events (blobs and sessions from step 4). New in 0.9 without a format change: older builds ignore it, and grants are filled in for apps approved before it. | The Capsule format. |
| `registry.db`, tables `id_folders`, `id_kit_switches`, `id_kit_grants` | What the person lets each app's sessions reach: the folders linked to an app, each kit's switch, and the signed grants that stand for them. New in 0.9 without a format change: schema step 2 adds the tables; builds before it refuse a registry at schema 2. | The Capsule format. |
| `registry.db`, table `id_approvals_used` | The one-use approvals already used, by approval id, each with the time it expires; a row is swept once its approval has been expired for a day, when the store opens and after every 256 records. New in 0.9 without a format change: schema step 5 adds the table; builds before it refuse a registry at schema 5. | The Capsule format. |
| `registry.db`, tables `memories`, `memory_revisions` | Memory: one row per memory (its id, `user`, `app` or `agent` scope, owner, optional container, current revision and that revision's text in the form two texts are compared in), and its kept revisions (the latest ten), each with its text, a random 16-byte salt and the salted SHA-256 a session's log names it by. Deleting a memory deletes every revision and salt, overwritten in the file. Purging sessions leaves memory. New in 0.9 without a format change: schema step 7 adds the tables; builds before it refuse a registry at schema 7. | The Capsule format. |
| `registry.db`, tables `automations`, `automation_runs` | Each app's local automations (name, trigger, missed-run rule and step as JSON in `spec`, whether it is on, a pause, and how far its schedule has been looked at) and the ledger of their runs and skipped fires, at most 200 per automation; a fire is started once (`UNIQUE (automation, fire)`). New in 0.9 without a format change: schema step 8 adds the tables; builds before it refuse a registry at schema 8. | The Capsule format. |
| `registry.db`, table `settings` | What the window (`app` empty) and each app keep by key: one JSON value per key, at most 64 KiB each and 512 keys per app. New in 0.9 without a format change: schema step 9 adds the table; builds before it refuse a registry at schema 9. | The Capsule format. |
| `identity/account.json` | The account the person is signed in to on this computer: the Isonomic ID, the account's address, the wallet's address if it was linked by a wallet, the way in (`email` or `wallet`), the email address if that was the way, and when. No secret. Removed when the person signs out. It counts only while `identity/person.log` of that ID binds that wallet or, with no wallet, while `identity/email-login.json` counts; with `on_chain`, which only test builds write, while `account/wallet.json` has this computer in that wallet's account. New in 0.9 without a format change: older builds ignore it. | The Capsule format, `version` 1. |
| `identity/email-login.json` | The ID that is an email account, and the fingerprint of the sign-in service's managed key for it. No secret and no email address. It counts only while `identity/person.log` of that ID commits that key. New in 0.9 without a format change: older builds ignore it. | The Capsule format, `version` 1. |
| `identity/wallet-claim.json` | The ID a wallet may own by now, and that wallet's address: test builds write it before the sign-in service is asked to keep the new log, and remove it once the service has answered. No secret. |
| `account/wallet.json` | Test builds only: this computer's public keys for a wallet's account on a chain, a random number for the account's first record, the wallet, and the account's computers as last read. No secret. Kept after a sign-out. `account/wallet-replaced-<n>.json` is an earlier one, for a set of keys the key store lost one of. Ordinary builds ignore both. | The file's `version`. |
| `identity/keys` | `generation N`: which set of key-store items is the person's. Absent means 1, the labels as first made. A restore from a recovery kit makes the next generation, labelled `isonomic-id:capsule/<capsule_id>/person/<N>/…`. | The Capsule format; absent in older Capsules, which keep the first labels. |
| `key-places` | Where this computer holds the ID's P-256 keys, one line per key generation: `<generation> secure_enclave`, `keychain` or `memory`, written once when the key store is first opened for that generation. No secret. Outside `identity/` so it never moves with a set-aside ID. | The Capsule format; absent in older Capsules, and written the next time the key store opens. |
| `identity/kit` | When the recovery kit was last exported (`exported_at`) and when the person said they saved it (`saved_at`), in Unix seconds. A restore clears `saved_at`, since the kit it used is spent. `recovery <hex>`: the public recovery key of the kit the person said they saved, written before its seed is deleted from the key store. | The Capsule format. |
| `identity/replaced-<UTC stamp>/` | An unused ID set aside, whole, when a recovery kit was restored over it (`replace_unused`) or this computer joined an email account. Never deleted; its key-store items are left. | The same. |
| `identity/unreadable/` | A kept log that no longer verified at start, moved here rather than deleted. | The same. |
| Outside the folder: the login keychain | The ID's keys and the recovery seed, labelled `isonomic-id:capsule/<capsule_id>/person/…`: a P-256 signing key and a P-256 device rotation key (in the secure chip when the build may use it), and the recovery kit's 32-byte seed. | Never leave the keychain. The seed waits there until the person confirms the recovery kit is saved, and is then deleted. |
| `services/postgres/` | The bundled database's data (PostgreSQL 18). | The database's major version, in its own `PG_VERSION`. The engine refuses a data directory of another major version, since one cannot read another's files. Moving to a new major version needs an upgrade step written for it, and a format bump. |
| `services/cache/` | The cache and queue service's data. | Its own. Disposable: losing it loses nothing a person made. |
| `services/vector/` | The vector database's data (`storage/`, `snapshots/`), the config the engine writes before each start (`vector.yaml`) and its key (`api.key`, 64 hex characters, user-only, made once). New in 0.9 without a format change: the engine makes the folder and the key at start, and older builds ignore them. | Its own storage format, under the pinned 1.20 release. A lost key is made again; nothing outside the engine holds it. Moving to a release that cannot read the storage needs an upgrade step written for it. |
| `reports/pending/` | Problem reports waiting to be shown, one JSON file each (`<unix millis>-<kind>.json`), written by the window and the engine. Each holds only scrubbed text; nothing is sent. The window prunes them (30 days, 20 at most). | The report format, 1 today, in each file's `format`. Older builds ignore the folder. |
| `unreadable/` | A `registry.db` that failed SQLite's check at start, moved here whole with its `-wal`, `-shm` and `-journal` as `registry-<UTC stamp>.db`, never deleted and never written. What still reads from it (chats, then stored files, then approvals) is copied into the new registry first; the engine's start message says how many chats came back and how many could not be read. | Not versioned; kept for recovery by hand. |
| `restore/`, `replaced/<stamp>/` | A backup being fetched, and what a restore set aside ([archive.md](archive.md)). | Not versioned; a draft. |
| `backup/` | The backup's settings, its last snapshot and a fetched restore's description ([backup.md](backup.md)). This computer's own: never in a snapshot. | Not versioned; a draft. |
| `logs/` | `engine.log` and the services' logs. | Not versioned; read by people. |
| `run/` | Sockets (or `/tmp/isonomic-<uid>-<hash>/` when the Capsule's path is too deep for one). | Not versioned; made at every start. |
| `settings/` | The window's settings, such as `start-at-login-off`. | The window. |

## The registry's schema

`registry.db` is opened in one place, `registry::Store`, which owns every table's definition (`crates/registry/src/store/schema.rs`).

- **Steps.** The schema is an ordered list of steps that is only ever added to. `PRAGMA user_version` is the number of steps applied. Step 1 is format 1's tables, made where missing, so a registry from a build before the steps (version 0) is adopted with its rows.
- **A step and the format.** Each step names the Capsule format it belongs to. A step that adds a table, or a column with a default, stays in the current format: a build from before the step refuses a registry at that schema (below), so no build reads it without knowing it. A step that changes a shape comes with a format bump, as below.
- **A later registry.** A `user_version` above this build's is refused and nothing is changed, the same rule as the marker's.
- **Settings.** Write-ahead logging (`-wal` and `-shm` files beside the database while it is open), a full sync on every commit, foreign keys enforced. The mode is kept in the file; a build from before it opens the file as it is.
- **Reading it from outside the engine** is not supported. A tool that must should open it read-write, which the write-ahead log needs, and should not copy the file while the engine runs.

## Changing the format

A change to any table's shape, to where something lives, or to what a file holds:

1. Bump `CAPSULE_FORMAT` in `crates/capsule-core/src/format.rs`.
2. Add the migration from the previous format, run by `format::open` before anything opens the data, and make it safe to run again after a crash part-way through. A change inside `registry.db` is a new schema step naming the new format; the store runs it in one transaction.
3. Write a new fixture beside the old one (`crates/agents/tests/fixtures/capsule-format-<n>/`) with the build that writes the new format, and keep the old fixture's test passing: every earlier format must still open.

A new table, or a new column with a default, is a new schema step and not a change of format (builds before the step refuse the registry); the older fixture's test says whether that holds.

## The test

`crates/agents/tests/older_capsule.rs` rebuilds the format 1 Capsule from `fixtures/capsule-format-1/` (the registry as SQL, the token key in hex, the token Chat was issued, its session) and opens it with this engine. The marker is added. Chat's old token still works without a new grant. Its session is listed with its title, its log reads back, and it takes a new message.
