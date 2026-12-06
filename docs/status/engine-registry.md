# Registry: status

Newest first.

## 2026-11-16 · Registry: a damaged registry gives back what it still can

- **Before the engine starts on a new registry,** what can still be read from the set-aside copy is copied into it (`registry::salvage`). Order:
  - the chats (`sessions` and their `session_events`);
  - the list of stored files (`blobs`);
  - the approvals (`grants` and `tokens`) and the ID's records;
  - indexes, which are made anew last, so a damaged index costs nothing.
  `services` is not copied: it is rebuilt at start.
- **The set-aside copy is never opened.** The work runs on a throwaway duplicate with its `-wal`, so the latest writes are read too, and the duplicate is removed afterwards.
- **Row by row, by key,** because a damaged page then costs only its own rows:
  - tables with rowids are read one rowid at a time;
  - a chat's events are read one sequence number at a time;
  - a row that fails to read is counted as lost, and a row that is not there was deleted;
  - probes are bounded, so a table whose root is damaged cannot hold up the start.
- **The start message says what came back,** for example "297 chats recovered, 3 could not be read. Approved apps keep their approvals." If nothing in the file could be read, it says so, and that apps must be approved again. In every case it says that data and files are kept, and that what was not recovered stays in the set-aside copy.
- **Checked, on a registry built with the engine's own table definitions:**
  - a damaged header gives back nothing, and says so;
  - one damaged page of the chats table costs only that page's chats, while every approval, every stored file and every recovered chat's history comes back;
  - a damaged page inside one chat's history: that chat comes back with the events on both sides of the page and is reported as missing part of its history, and every other chat is whole;
  - a damaged index costs nothing;
  - in each case the set-aside copy is unchanged byte for byte, no working copy is left, and the new registry passes the check.

## 2026-11-14 · Observed state ported; built locally, not yet on GitHub

**Built**

- The service table carried over: allocated port, lifecycle state, restart count, last-healthy time, and the aggregate status rule.
- New: a `socket` column and `record_socket`, for services that listen on a Unix socket.
- New: the last-healthy stamp comes from an injected clock, so its test no longer reads the wall clock.
- Persist-then-publish is kept where it was: the supervisor writes the registry row before it sends on the state channel. The ported test that caught the original race is included.

**Verified**

- 4 tests, part of the 51 that pass in the engine workspace.

**Deferred**

- Desired state, grants, schedules, app manifests and the audit index. The registry holds observed state only for now. Desired state arrives with the broker, the rest with their milestones.
- A schema version and migrations: needed before the first release that carries real user state. **Done since:** the Capsule format marker and its migration rule (#57, `docs/capsule-format.md`).
