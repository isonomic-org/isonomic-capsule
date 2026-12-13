# Memory: status

Newest first. The store of things the person asked Isonomic to remember, and the engine's side of the memory interface (#18).

## 2026-12-13 · The memory store in `registry.db`, and who reaches which memory

**Built** (`crates/memory`):

- **Where memory is kept.** In `registry.db`, beside the session log, through `registry::Store`: schema step 7 adds `memories` (one row per memory: id, scope, owner, container, current revision) and `memory_revisions` (the kept revisions, each with its text, its salt and its salted hash). No new service runs for memory, and a backup or a salvage of the registry carries it. See [the Capsule format](../capsule-format.md).
- **`memory::MemoryRecords`** has the calls and rules of the harness's memory store and resolver (`save`, `get`, `revisions`, `search`, `list`, `delete`, `resolve`, with the same types and error codes), and `tests/contract.rs` holds it to the harness's contract for them, row for row, in memory, on disk and on a multi-thread runtime:
  - a write creates a memory or a new revision of one (of the memory it names, or of the memory in the same place whose text matches ignoring case and spacing); a revision keeps the memory's id and place; only the latest 10 revisions are kept, an older one goes with its salt;
  - at most 500 characters per memory and 2,000 memories per scope; a refusal never quotes the text;
  - each revision gets 16 random bytes of salt from the system's secure source and is named by SHA-256 over salt and text; ids are `mem_` and 32 random hex digits;
  - a reference resolves to its text only when its hash checks out (`memory.hash_mismatch` otherwise), and to "deleted" once the revision is gone;
  - search: every word of the query anywhere in the text, ignoring case, within the places asked, the most recently changed first.
- **A delete leaves nothing behind.** Deleting a memory takes every revision and salt in one transaction, with SQLite's secure delete on for it (so the rows are overwritten in the file, not only unlinked) and the write-ahead log emptied after it. The test reads the registry's files after a delete and finds no trace of the text, in any case (the store also keeps a lowercase copy to compare texts by). The setting is put back afterwards: the connection is the registry's one writer.
- **Purging an app's sessions leaves its memory.** Memory is not a session's; nothing in a purge touches these tables. A test purges an app's session through the session store and finds its memories, revisions and salts as they were.
- **Persist, then publish.** Every change is committed before it goes out on `MemoryRecords::subscribe`, and changes go out in the order they were committed (one change at a time, from its write to its publication). A change names the operation, the revision and its place, never the text; a refused write publishes nothing.
- **`memory::Memories`, the engine's side of the memory interface**, over the store and the engine's clock:
  - callers: the shell reaches every memory; an app reaches its own memory (every container of it) and, with the person's grant, the user's. Another app's memory and an agent's answer `memory.not_found`, as if they were not there, and a store failure answers `memory.backend`, never `memory.not_found`; a place the caller may not write to is refused (`memory.bad_place`);
  - `list` (a scope, one container, or everything the caller may read; oldest first, in pages of at most 200 with a cursor), `search`, `get` (the kept revisions), `put` (the person's own add or edit, stamped by the engine's clock to the millisecond, like the store's own writes, so a mixed search is newest first), `forget`, `reset` (one place whole, in one transaction, a change published for each memory), `resolve` (within the caller's memory only), and `subscribe`, a feed that shows each caller only the changes it may see and says when it fell behind.
  - What a model saves through the store (the harness host) reaches the person's page and feed like the person's own edits.

**The harness version.** The harness's memory traits first appear at harness commit `745948d`, after the one the engine and the SDK pin (`25a19d8`), and the engine builds one copy of the harness (`agents/tests/one_harness.rs`). So the crate keeps the traits' shapes itself, on the pinned `harness-core`; once both pins move, `MemoryRecords` implements the traits by passing each call through, and its tests run the harness's own contract too.

**Not done yet:**

- **The wire.** The SDK has no `memory.*` calls yet, so the broker does not serve them; `Memories` is what it will call, one method per call. The grant that lets an app use the user's memory, and the user-action token a reset needs, are the broker's to check when it does.
- **The host.** The agents host runs on the harness the SDK pins, which has no memory kit; it gets `MemoryRecords` once the pins move. The gateway's rule for memory with remote models is already in `agents::privacy` (a memory-tagged request never goes to a remote provider).
- **The binary** does not open the store yet: nothing would call it before the wire or the host.
- A text index, embeddings and export are left for when the store outgrows a scan of one scope (at most 2,000 short texts) or the interface asks for them.
