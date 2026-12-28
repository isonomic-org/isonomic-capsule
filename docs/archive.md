# Backup and restore of a whole Capsule

`crates/archive` saves a Capsule as encrypted packs at a destination and restores it on another computer. **The format is a draft and is not fixed:** a later build may refuse what this one wrote. The engine serves it through the SDK's `backup` interface ([backup.md](backup.md)).

## What a snapshot holds

| In it | Left out |
|---|---|
| `registry.db`: chats, memory, settings, automations, approvals | Models, which are downloaded again |
| `blobs/`: stored files | `identity/`, `account/` and every key in the key store |
| `services/postgres/`: the apps' database | `secrets/token.key`, so no app token works elsewhere |
| `services/vector/storage/` | `connections.json` and `providers.json`: they are added again |
| `agents/workspaces/`, `agents/runs.jsonl` | The cache, logs, sockets, reports, `settings/` |

`contents.rs` names what is in it. Anything else, including what a later build adds, is left out until it is named there. Names that are not UTF-8, and sockets and pipes, are left out too, and `Saved::left_out` lists them.

A snapshot is taken of still files. `Quiet::hold` takes the engine's own lock, for a Capsule no engine runs on. `Quiet::paused` is for the engine itself, once it stopped the apps' database and the vector store: the registry it has open is then copied whole first. The database is copied as files, so it must have been stopped cleanly.

## The draft format

- **Pieces.** A file is cut every 1 MiB. A piece's name is a keyed hash of its bytes. A piece the last snapshot has is not sent again.
- **Packs.** Pieces are sealed with ChaCha20-Poly1305 into packs of about 32 MiB, 56 MiB at most. A pack is named by the SHA-256 of its bytes, so whoever stores it can check it without a key. In the clear are a magic word, the draft number, the key's number and a salt. Each pack has its own key, derived from the archive key and the salt.
- **The list.** The last pack holds one piece: JSON with every path, and where its pieces are.
- **The head.** `Head` names the list, the key's number, the bytes the snapshot needs and its own number. It is the only thing that changes at a destination.

What the destination can see: the number and sizes of packs, when they come, and the size of the list. It cannot see names, contents or how many files there are.

To change the draft, change `pack.rs` or `index.rs`; nothing else knows the bytes. `DRAFT` stays 0 and promises nothing until the first real backup. After that a number is never used for two formats.

## Saving

`save` sends the new packs, then the list, then the head. Cut short anywhere, it leaves the last snapshot as it was, and the next save sends only what is missing. The caller keeps the head it got and hands it in the next time:

- A head at the destination that is not that one is `Conflict`. The person chooses; nothing is written over.
- If the answer to the last call was lost, the head there may be this computer's own, and that is a `Conflict` too. Handing that head in goes on from it.
- No head, or an earlier one, is `WentBack`: the destination lost or hides a snapshot.

The database is tried whole, with a real server, by `ISONOMIC_TEST_POSTGRES_BIN=<bin> cargo test -p archive -- --ignored`.

A registry that fails SQLite's check is not saved.

## Restoring on another computer

1. `fetch` writes the snapshot into `restore/` in the new Capsule. The engine may be running. A fetch cut short goes on where it stopped.
2. `apply` puts it in place while no engine runs, or at the engine's start before anything opens the data (`Quiet::starting`). Every part moves whole, and what was there goes to `replaced/<stamp>/`. If it is cut short it must be run again **before anything opens the Capsule**; the marker is `restore/ready`.

A Capsule that holds chats, memory, automations or files is refused: a restore never merges.

**The new computer stays itself.** Two computers of one account may each have their own Isonomic ID, so nothing here assumes one ID for an account:

- The new computer keeps its Capsule ID, Isonomic ID, account, token key and tokens. Its next snapshot is the first of a line of its own.
- Apps approved on either computer stay approved. An app gets grants from the new computer's ID when it is next opened.
- Linked folders, kits' switches, remembered approvals and other devices' access are the new computer's own. The person gives them again.
- Automations come back turned off, since the old computer may still run them.

## The archive key

`ArchiveKey` is handed in. Where it is kept, and what gives it to a new computer (another computer or a wallet), is not decided here.

## Progress and stopping

`save_watched` and `fetch_watched` tell a `Watch` the bytes sent or read after each pack. A fetch asks it before each pack whether to stop, and then ends with `Stopped`; a later fetch of the same snapshot goes on. A save is never stopped part-way. `discard` throws a fetched restore away; `waiting` says whether one waits.

## Destinations

`Destination` has six calls: which packs are there, store one, read one, read the newest head, read a head by its number, replace the head if it is still the one named. A `Folder` also lists the Capsules it holds, every snapshot of one, and keeps small files beside them on named shelves (who can open each Capsule's backup). Signing, proving that a head is the newest and paying belong behind it. `Folder` is a destination on a disk and cannot prove that a head is the newest (`Freshness::NotProved`); the person must be told the snapshot's age before a restore.

## Not there yet

- Dropping old snapshots, and packing again packs that are mostly unused.
- A Capsule whose list is over 56 MiB: roughly 500 GB of large files, less with many small ones.
- A new archive key: everything is sent again under it.
- A database of another major version, which is refused.
- A run on a Mac.
