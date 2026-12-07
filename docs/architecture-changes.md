# Capsule engine: ranked changes and open questions

The changes that take the engine from its [current state to the target architecture](architecture.md), in rank order, and the questions still open. "F" numbers and "target items" refer to that file.

## Ranked changes

Impact H/M/L. Effort S (under a day), M (days), L (more). Risk: chance of a regression.

| Rank | Change | Impact | Effort | Risk | Notes | State |
|---|---|---|---|---|---|---|
| 1 | One `open()` for `registry.db`: WAL, `synchronous=FULL`, a busy timeout on every connection (`ServiceRegistry` had none), `foreign_keys=ON`. Align `check` and `salvage` with it, hot journal included (F5). | H | S-M | M | Readers stop blocking on writers. FULL is kept, so no acknowledged commit is lost on a power cut; the price is a sync on every commit (open question 1). | In place (#107) |
| 2 | Take SQLite off the runtime: one writer thread and two reader threads for `SessionStore`, `GrantStore`, `ServiceRegistry`, blob rows and the ID's resources; `prepare_cached`; drop the existence query per page. | H | M | L | Removes stalls of up to 5 s on worker threads during turns. | In place (#107), except the existence query per page |
| 3 | Broker fixes: an error reply on encode failure (F1); start `system.subscribe` after its reply (F2); drop finished subscriptions; poison-tolerant grants lock (F8). | H | S | L | Each is a few lines, with a hermetic test. | In place (#106, #107) |
| 4 | Model stream integrity: an end without a finish reason becomes an error; a worker error is transient (F3); report real token counts, not chunk counts. | H | S | L | Ends silent truncation; lets the host retry. | In place (#106), except token counts: the provider reports no usage |
| 5 | Lifecycle: signals before the tier start (F6); call `Host::shutdown()` (F4); the shutdown order of target item 7. | M-H | S | L | Matches `docs/plans/agents.md`. | In place (#106) |
| 6 | A RAM reservation ledger, gating on the running estimate, made atomic with the worker start. | H | M | L | Stops two cold starts at once from overcommitting a small machine. | Open (#108) |
| 7 | appdb: release the `clients` map lock before awaiting a role; a small pool per role; skip the txid query on reads; cache prepared statements. | H under load | S-M | L | One slow app no longer blocks all SQL. | Open (#108) |
| 8 | Supervisor fixes (F7): reset backoff after Healthy, reset state on a failed spawn, a lossy log pump, stand the guardian down, kill the whole group, do not hold the lock through readiness, retry a failed first start. | H | S | M | Ported code: Omar approved the fixes as one change, with the retries and the joined restart. | In place (#105) |
| 9 | Gateway admission: a slot semaphore per worker, the foreground ahead of titles, settle per slot. | H with more than one session | M | M | Measure re-read time on the Intel Mac before and after. | Open |
| 10 | A token → `Arc<Manifest>` cache in `Apps`, cleared on grant or revoke. Identity: remember resource misses per version and stop re-granting on every `NeedsGrants`. | M | S | L-M | Invalidation must follow revocation exactly. | Open (#108) |
| 11 | `has_call` against the host's memory or a `(session, call)` index. Split `list_meta` so its index is used. | M | S | L | An index table is a new table, not a format change. | Open |
| 12 | Blobs: a lock per handle, no lock during reads, an orphan sweep at start, file deleted before row (or a tombstone). | M | M | L-M | Blob calls across apps stop running one at a time. | Open |
| 13 | The durable-write helper (target item 2), starting with `connections.json`. Merge the two log rings. | M | S | L | Durability after power loss. | `connections.json` in place (#107); the rest open |
| 14 | Harness, upstream: lazy load and eviction, `get_meta`, skip an unchanged `put_meta`. | H at scale | M-L | M | Cross-repo; moves the harness pin in the SDK and the capsule. | Open |
| 15 | Live queries ticked by schema or table instead of by any write. | M | M | M | Fewer reruns with many apps. | Open |
| 16 | Serve `system.retry` (add `retry` to `System`). | M | S | L | Closes the one SDK gap. | Open |
| 17 | Crate boundaries (target item 3). | L-M | M | L | No behaviour change. | Open |
| 18 | Framing: a buffered writer, the prefix without a copy, SQL rows serialised once; keep the hash state across a download resume. | L-M | S-M | L | Streaming and resume cost. | Open |
| 19 | Docs: refresh `plans/agents.md`. | L | S | L | | Open |

Order: 3, 4, 5 first; then 1 with 2; then 6, 7, 10, with 8 (approved); then 9, 11, 12; 14 to 17 later.

## Open questions

1. **Durability.** `registry.db` runs WAL with `synchronous=FULL`: every commit is synced and none that was acknowledged is lost. Is the sync per commit affordable for session events on the Intel Mac? This needs a timing there; until one says otherwise, FULL stays.
2. **WAL and read-only openers.** The kit code opens `registry.db` read-only. A WAL database needs a writable `-shm`, or `immutable`. Which outside readers, if any, must keep working (the window, support tools)?
3. **Request concurrency.** Does the SDK promise in-order replies per connection? If it does, concurrent handlers need a reorder buffer.
4. **Session retention.** What is the expected count and size of sessions after a year? That decides whether lazy loading (rank 14) is a version 1 or a later concern.
5. **Slots.** Should a title share the conversation's worker, or run on the smallest model in its own worker under the ledger?
6. **The supervisor's ported behaviour (F7).** Answered: approved as one change (#105), with the behaviour beyond a straight port: retries of a failed first start, a second `start` that joins a restart, and `ServiceError::Stopped`.
7. **Schema ownership.** Should the storage layer own the identity and session tables, or should each crate register its migrations with it?
8. **The area spec.** `isonomic-desktop/docs/architecture/` should be checked against the [target](architecture.md#2-target-architecture). Where should the target live in the long run?
