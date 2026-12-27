# The backup interface in the engine

`crates/backup` serves the SDK's `backup` interface (`docs/interfaces/backup.md` in isonomic-sdk) over `crates/archive` ([archive.md](archive.md)). Shell only: `proto::auth` refuses an app and another device, and checks every folder and name, before a call reaches it. **The format is still a draft**: a later build may refuse a backup this one made.

## What it keeps

`backup/` in the Capsule is this computer's own and is never in a snapshot:

| File | What |
|---|---|
| `backup/settings.json` | Where backups go, whether they run on their own and how often, when they were turned on, the head of the last snapshot saved from here, and why the last save failed. A new destination clears the last two. |
| `backup/restore.json` | What a fetched restore is, beside `restore/ready`, until the next start puts it in place. |
| `backup/registry.db` | Only while a save runs: the copy of the registry it reads. |

## The calls

| Call | What the engine does |
|---|---|
| `backup.get` | The settings, the last snapshot, the next time it runs on its own, what runs and how far, the last failure, a restore waiting for the restart. |
| `backup.configure` | Keeps the change. Turning `automatic` on with no destination is `backup_no_destination`. A new destination while a save or a fetch runs is `backup_running`. |
| `backup.now` | One save to the destination. A folder that is not there, or a Vault out of reach, is `backup_unreachable`. A conflict or a folder that went back is found before anything is stopped. A newest head this Capsule's key opens is its own (a save whose answer was lost, or a folder chosen again), and the save goes on from it. `after` saves on top of that snapshot only: if yet another came since, it is `backup_conflict` again. A failure is kept as the problem, only while the destination is the one it was for; the next save that works clears it. |
| `backup.snapshots` | This Capsule's snapshots at its destination, or with `folder` (or `vault: true`) every Capsule's there, newest first. Never `as_of`: neither proves the newest yet. |
| `backup.restore` | Reads the snapshot by its number, opens its key ([below](#the-key)) and fetches it into `restore/`. The engine runs on meanwhile. A computer that holds chats, memory, automations or files is `backup_not_fresh`. |
| `backup.restore_cancel` | Stops a fetch before its next pack (its `backup.restore` answers `backup_cancelled`; a later fetch of it goes on where it stopped). A fetch that ends as the cancel comes is thrown away and answers `backup_cancelled` too. With no fetch running, throws away a fetched restore. While a save runs, `backup_running`. |

`backup.now` and `backup.restore` are answered when they end; the connection serves other calls meanwhile. One save or fetch runs at a time, and a save counts as running until its outcome is kept. Each change, and progress at most four times a second, goes to the shell's status subscription as `backup_change`. A save's `total` is known only at its end; a fetch knows it from the start.

`computer` is never set: a head at a folder is in the clear, so it holds no name of a computer.

## Where snapshots go

A destination is a folder or the account's Cloud Vault (`Destination::Vault`). Each call opens the place it names (`place.rs`) and then works on it through `Store`: the archive's `Destination` plus listing and the key's note. A folder is `archive::Folder`. Vault is whatever `Options::cloud` gives (`CloudVault`): it keeps the same packs, heads and note a folder does, encrypted with the same key, and never opens them.

- While "Only this device" is on (`Options::remote`), choosing Vault, listing it, saving to it and restoring from it are `remote_disabled`; a save keeps that as its problem. A save or a fetch under way stops reaching Vault at its next call once the switch is turned on, and fails there.
- Vault is reached before it is kept as the destination, one `backup.configure` at a time. One the network does not reach is `backup_unreachable`, on every call.
- `backup.get` shows `vault` (plan and bytes used) while Vault is the destination, as `CloudVault::usage` last heard it; that call never blocks.
- The client is `crates/cloud-vault`, reached through `backup::Cloud` (`src/cloud/`); see [cloud-vault.md](cloud-vault.md). **Only a test build reaches Vault**, its test version, when `ISONOMIC_TEST_VAULT_URL` and `ISONOMIC_TEST_VAULT_KEY` are set. Any other build has `cloud: None`: choosing Vault answers `backup_unreachable` and says so, and the destination stays as it was.
- Vault needs the recovery kit on this computer for now (`backup_key_missing` without it): the kit names the account and opens it on another computer. Opening it with the account's wallet or email sign-in instead, when no computer is left, waits on the identity library.
- A snapshot in Vault opens, like one in a folder, with the key's note sealed to the recovery kit; the notes are kept in the account's wraps blob.
- A computer that isn't in the account (it has the kit alone) lists and restores; a save from it is refused, plainly.

## Saving while the engine runs

A save waits for the apps' database and the vector store to settle if they are starting (two minutes at most), stops those that run, holds back any start of the vector store, reads the Capsule, and starts them again. Calls that need them meanwhile answer as they do while a service restarts. The registry stays open: it is copied whole (`VACUUM INTO`) and the copy is saved. Agents' workspaces and stored files are read as they are at that moment. Once the engine is stopping, a save that runs does not start the services again.

## The schedule

With `automatic` on and a destination, the first save runs at once and the next one `every` (hourly, daily, weekly) after the last. A save that failed, or whose outcome could not be kept, is tried again 15 minutes later at the soonest. The schedule looks at least once a minute, so a computer that slept catches up when it wakes.

## The key

- Made at the first save and kept in the computer's key store (`capsule/<capsule id>/backup-key`). It never crosses the wire. A key made again (the key store lost it, or keeps keys in memory for the run) takes the number after the folder's newest snapshot's, and everything is sent again under it.
- A copy is kept beside the snapshots (`notes/<capsule id>` in the folder), sealed with ChaCha20-Poly1305 under a key derived from the person's recovery kit seed. The note names the kit's fingerprint, the key's number, a name of the key that gives nothing away, and the Capsule. It is written again when the kit or the key changes. It holds the newest key only: snapshots under an older key restore only on this computer.
- Restoring a recovery kit on a computer keeps the restored kit's sealing key in that computer's key store, as the restore spends the kit. With it, `backup.restore` opens the note; without it, `backup_key_missing`: restore the kit first.
- Until this computer holds a kit of its ID (no ID yet, or an account it joined), no note is written: its backups restore only on itself. The log says so at each save.

## Restoring

`apply_at_start` runs at the engine's start, after its lock and the format check and before the registry is opened. It puts a fetched restore in place and sets what was there aside in `replaced/<stamp>/`. One partly in place stops the start, and the next start goes on with it. One that fails before anything moved (the Capsule was used since the fetch, or its registry cannot be read) is thrown away, the log says so, and the start goes on.

## Not there yet

- Dropping old snapshots (Desktop's 7 daily, 4 weekly and 12 monthly); every snapshot is kept.
- Vault in a build people download (it waits on the real service), a second computer saving to the same account, and a paid plan (it is `testing`, free, for now).
- Two computers that copied one Capsule (one Capsule ID) each make their own key, so the last to save writes the note.
- A save that the engine's stop cuts short may have written its head; the next save finds it is its own and goes on.
- A run on a Mac, and the whole engine with a real database and vector store.
