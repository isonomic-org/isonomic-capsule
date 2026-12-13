# Engine QA, 8 Dec 2026: model gateway, agents, identity and connections

The items of these areas from [2026-12-08-review.md](2026-12-08-review.md), moved here to keep each file small. Severity and numbering are as there.

### Model gateway and agents

**QA-15 · M · `crates/gateway/src/fetch.rs:95`, `crates/gateway/src/downloads.rs:224`.** A model download can hang for ever before its first byte. The request is sent outside the stall watch and the client has no connect or response timeout, so a server that accepts and never answers (or a connection lost in sleep) keeps the model "downloading" until it is cancelled. *Reproduce:* a listener that reads the request and never replies; `fetch` never returns. *Fix:* race the send against the stall too, and set a connect timeout. **Fixed 9 Dec 2026: the stall watch covers the request and its headers; 30 s connect limit.**

**QA-16 · M · `crates/gateway/src/setup.rs:74-86`.** `models.remove` takes the worker out of the map, waits for it to stop, then deletes the file. A chat on the same model in that wait starts a new worker on the file about to go; it then holds memory with no file behind it, and `shutdown` may never stop a worker cloned before the removal. *Reproduce:* warm a model, then join `models.remove` with `models.stream` on it; a worker pid outlives the removal. *Fix:* a "removing" set under the workers lock that `worker()` refuses until the file is gone. **Fixed 9 Dec 2026: a removing set under the workers lock; a call that held the worker stops it again.**

**QA-17 · M · `crates/agents/src/model.rs:200-341`.** A model stream the host drops (shutdown, purge, a hang timeout) keeps its server slot: cancellation is a polled flag, a dropped receiver is seen only when a send fails, and tool-call-only chunks send nothing. *Fix:* add the sender's `closed()` to each `select!`, and check the cancel flag on a short tick. *Fixed 9 Dec 2026:* the stream wakes on the cancel token itself, with no tick.

**QA-18 · L · `crates/gateway/src/downloads.rs:331,339-348`.** Cancelling and at once restarting a download can land a write of the aborted task in the new run's part file; the checksum then fails and the part is deleted. The old task's unconditional entry removal can also remove the new run's entry. *Fix:* await the aborted task before a restart; tag each run with a number checked on removal. **Fixed 9 Dec 2026: cancel stops between writes, each part file is held by one run at a time, runs are numbered.**

**QA-19 · L · `crates/gateway/src/fetch.rs:120-131,155-157`.** The part file is synced only at the end. After a power cut a resume trusts a part that may end in garbage, fails the checksum and starts over from nothing. *Fix:* a synced checkpoint every few hundred MiB, or one automatic retry from zero after a failed resume. **Fixed 13 Dec 2026: a fetch that continued a part and then fails its checksum starts over once, from nothing, in the same call.**

**QA-20 · L · `crates/gateway/src/setup.rs` (`remove`), `crates/gateway/src/service.rs:175-182`.** A cancelled download's part file is never removed (`models.remove` refuses a model that is not installed), and the free-space check ignores downloads already running. *Fix:* let remove delete the part; subtract the bytes other downloads still need. **Fixed 9 Dec 2026: remove deletes the part; the free-space check counts the other downloads.**

**QA-21 · L · `crates/gateway/src/providers.rs:281`.** Every remote call builds a new HTTP client, so every turn pays a new connection and handshake. *Fix:* keep one client per provider. *Fixed 9 Dec 2026.*

### Identity and connections

**QA-22 · M · `crates/connections/src/stdio.rs:43-77,128-134`.** A local tool server started through a launcher that forks keeps running after `remove`: only the direct child is killed, there is no process group, and the reader task keeps the child's stdin open. *Reproduce:* a stand-in that starts `sleep 1000 &` and records its pid, then speaks the protocol; after `remove` the pid is alive. *Fix:* start the server in its own group and kill the group; drop stdin and abort the reader on close. *Fixed 9 Dec 2026.*

**QA-23 · L · `crates/identity/src/kit.rs:223-236,387-403`.** `in_use` answers "not in use" on any error, so a busy registry lets a restore set aside an ID that is in use. Two restores at once both append a recovery entry from the same seed, and one reply's kit matches nothing on disk. *Fix:* treat errors as in use; one restore lock, with the checks repeated inside it. Fixed 9 Dec 2026.

**QA-24 · L · `crates/connections/src/stdio.rs:62`.** Lines from a local tool server have no length cap (the HTTP side caps answers at 8 MB). *Fix:* read with a limit and drop the server past it. *Fixed 9 Dec 2026.*

**QA-25 · L · `crates/identity/src/resources.rs:84-86`.** The resources cache is cleared before the write commits; a read in between caches the old row until the next write. Today this gives wrong refusals only. *Fix:* clear after the write as well, or use a generation number. Fixed 9 Dec 2026.

**QA-26 · L · `crates/identity/src/files.rs:46-60`, `crates/identity/src/kit.rs` (`set_status`), `crates/connections/src/lib.rs:224-238`.** One fixed part name per file, so two writers collide; the kit status is an unlocked read-modify-write; `Connections::add` stores the token before the list, so a failed save leaves it behind. *Fix:* unique part names (as `capsule_core::durable` has), a lock around the status, save the list first. Fixed 9 Dec 2026.
