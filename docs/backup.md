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
| `backup.now` | One save to the folder. A folder that is not there is `backup_unreachable`. `after` saves on top of that snapshot only: if yet another came since, it is `backup_conflict` again. A failure is kept as the problem; the next save that works clears it. |
| `backup.snapshots` | This Capsule's snapshots at its folder, or with `folder` every Capsule's there, newest first. Never `as_of`: a folder proves nothing. |
| `backup.restore` | Reads the snapshot by its number, opens its key ([below](#the-key)) and fetches it into `restore/`. The engine runs on meanwhile. A computer that holds chats, memory, automations or files is `backup_not_fresh`. |
| `backup.restore_cancel` | Stops a fetch before its next pack (its `backup.restore` answers `backup_cancelled`; a later fetch of it goes on where it stopped), or throws away a fetched restore. While a save runs, `backup_running`. |

`backup.now` and `backup.restore` are answered when they end; the connection serves other calls meanwhile. One save or fetch runs at a time. Each change, and progress at most four times a second, goes to the shell's status subscription as `backup_change`. A save's `total` is known only at its end; a fetch knows it from the start.

`computer` is never set: a head at a folder is in the clear, so it holds no name of a computer.

## Saving while the engine runs

A save stops the apps' database and the vector store (those that run), reads the Capsule, and starts them again. Calls that need them meanwhile answer as they do while a service restarts. The registry stays open: it is copied whole (`VACUUM INTO`) and the copy is saved. Agents' workspaces and stored files are read as they are at that moment. Once the engine is stopping, a save that runs does not start the services again.

## The schedule

With `automatic` on and a destination, the first save runs at once and the next one `every` (hourly, daily, weekly) after the last. A save that failed is tried again 15 minutes later at the soonest. The schedule looks at least once a minute, so a computer that slept catches up when it wakes.

## The key

- Made at the first save and kept in the computer's key store (`capsule/<capsule id>/backup-key`). It never crosses the wire.
- A copy is kept beside the snapshots (`notes/<capsule id>` in the folder), sealed with ChaCha20-Poly1305 under a key derived from the person's recovery kit seed. The note names the kit's fingerprint, the key's number and the Capsule. It is written again when the kit changes.
- Restoring a recovery kit on a computer keeps the restored kit's sealing key in that computer's key store, as the restore spends the kit. With it, `backup.restore` opens the note; without it, `backup_key_missing`: restore the kit first.
- Until this computer holds a kit of its ID (no ID yet, or an account it joined), no note is written: its backups restore only on itself. The log says so at each save.

## Restoring

`apply_at_start` runs at the engine's start, after its lock and the format check and before the registry is opened. It puts a fetched restore in place and sets what was there aside in `replaced/<stamp>/`. One partly in place stops the start, and the next start goes on with it. If the Capsule was used since the fetch, the restore is thrown away and the log says so.

## Not there yet

- Dropping old snapshots (Desktop's 7 daily, 4 weekly and 12 monthly); every snapshot is kept.
- A cloud destination. A paid one will check the person's subscription before it takes a save, behind `Destination`; a destination of a kind this build does not know is refused already.
- Two computers that copied one Capsule (one Capsule ID) each make their own key, so the last to save writes the note.
- A run on a Mac, and the whole engine with a real database and vector store.
