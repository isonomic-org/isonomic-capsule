# Agents: status

Newest first. The host for agent sessions (`crates/agents`), over the harness host. Earlier entries of 9 Dec 2026 are in [agents-2026-12-09.md](agents-2026-12-09.md), of 7 Dec and 27 Nov 2026 in [agents-2026-12-07.md](agents-2026-12-07.md), of 16 Nov 2026 in [agents-2026-11-16.md](agents-2026-11-16.md), of 15 Nov and earlier in [agents-2026-11-15.md](agents-2026-11-15.md).

## 2026-12-09 · Agents: a cancelled step stops waiting on a host that stopped reading

- **A model step cancelled while its stream is full ends at once** (`GatewayModel::stream`, `model_events::send`): every event it passes on mid-reply (text, reasoning, tool calls, the title, its end or its error) now also waits on the cancel token, so a host that cancels but keeps the stream unread no longer holds the model request open until it drops the stream. An event with room still goes through as before. A text or reasoning send that fails (stream dropped or step cancelled) now ends the step through `settle.stopped`, as the wait on a dropped stream already did, so the next reply waits for the stopped one's slot.
- **Tests:** against a scripted provider sending more text than the stream holds and then keeping its side open, a step cancelled once its stream is full closes its connection (`tests/dropped_streams.rs`); `model_events` tests a send on a full channel giving way to the cancel.

## 2026-12-09 · Agents: a cancel reaches only the caller's own sessions

- **Tested:** another app's session and a made-up session id each answer not found to `sessions.cancel`, and the stop the model server shares between sessions is not set off; the owner's cancel of a session with no turn open stops nothing either (`tests/cancel_scope.rs`, `cancel.rs`).

## 2026-12-09 · Agents: a model step given up lets go of its request at once

- **A model step the host stops or drops frees its place on the model server at once** (`GatewayModel::stream`): the step now also waits on the turn's cancel token and on its own stream being dropped, while it waits for quiet before a title, waits after a stop, opens the request and reads the reply. Before, a cancel was seen only at the next chunk or a person's stop, and a dropped stream only when a send failed, so a reply sending only tool-call pieces, or a server that had not answered, kept its place. No polling: the cancel token wakes the step.
- **Tests:** against a scripted provider that keeps its side open, a step dropped while the reply sends only a tool-call piece, and one cancelled while the server has not answered, both close their connection (`tests/dropped_streams.rs`).

## 2026-12-09 · Files and blobs: the kept-size answer's edges

- Tests (`agents/tests/files_kept_limit_links.rs`): without a standing read grant a big file is answered as its folder answers (no size is looked at); a link out of the folder is answered as the folder answers and the change refused as leading out; a link inside the folder to a big file is answered as that file, as the change through it is refused for its size. No behaviour changed.
- Notes: `EngineBlobs::new` must be given the broker's own `Blobs` (one lock); its `meta` reads the row alone, so a missing or short file under a complete row is caught only when bytes are read.

## 2026-12-09 · Files: a change to a file over the kept limit asks as one that cannot be undone, and is refused

- **Built on harness `2a3109c`:** the files tools ask `FileSystem::reversible_at(place)` for every place a change touches (a move: both names, so its destination folder counts too). `EngineFiles` answers no for a file over `PRE_IMAGE_MAX` (16 MiB) as it is then, walked as a read walks it; elsewhere the folder's answer. Asked per place, not per act, so a move or a move to the Trash of such a file asks as one that cannot be undone too, though the service can still undo it.
- **Such a write is still refused** with `files.too_large`, the file left as it is: the approval now already says it cannot be undone. Making it with nothing kept waits for the harness to say which call an ask is for (isonomic-harness#156).
- **Skills:** `MemoryScopes::allow_skill_save` is the harness's in-memory switch; the engine's own resolver keeps the default for `may_save_skills` (every app) until skills are on the wire.
- **Tests:** `tests/files_kept_limit.rs`: the write tool over a sparse file of 16 MiB and one byte asks with `reversible: false` and is refused with `files.too_large`, whole or appended, the file unchanged; a file one byte under the limit is kept and undone; at the service, writes over a small limit are refused and moves and the Trash are made and undone as before; a move into another folder, inside one linked for reading only, and into a folder the disk will not write in answer as before. The contract's service wrapper passes `reversible_at` through.

## 2026-12-09 · Fuzz targets for the files kit's paths

- **`fuzz/files_walk`** walks generated paths, as given and as `files::resolve` parses them, over a real folder tree with up to eight generated links (relative, or full paths into the folder or beside it). What the walk opened is always inside the linked folder and is what the path it reports names there; it never opens version-control metadata or anything inside it. **`fuzz/files_names`** checks the protected-name folding and `files::resolve`: folding twice is folding once, a protected name stays protected in any case, everything the harness protects is protected here, a parsed place has only plain steps. The walk and the guard were already public; nothing in `agents` changed.
- **Ten minutes each, no failure:** `files_walk` 2.5 million runs (coverage 1,296 edges), `files_names` 0.9 million (691). The minimised corpus is committed (`fuzz/corpus/`); how to run them is in `fuzz/README.md`. A place whose last step is white space alone does not parse back to itself (the space is trimmed); that is the harness's parsing and the target allows it.

## 2026-12-09 · Attachments: the owner check reads no bytes; tidying at start

- **`EngineBlobs::meta`** answers the host's owner check on an attachment from the blob's row (owner, first linked session, media type, size), as `get` would but without opening the file. A blob whose row is whole but whose file cannot be read is still taken by `sessions.send` (`tests/attachments.rs`).
- **At start** (`EngineBlobs::at_start`, before the host recovers): every record in `session_blob_sends` is deleted (records only; the links they held stay, as for a send the host took), and blob files with no registry row are deleted (`broker::Blobs::sweep_unlisted`).
- **A refused send** whose links cannot be let go of answers the host's refusal, not `internal`; the failure is logged and the links are only kept longer.
- **Skills:** `ScopeResolver::may_save_skills` keeps the host's default (true): no manifest permission exists for it yet, and no skills are served.
- **Input bounds:** `tests/input_bounds.rs` calls the service in-process with input over 8 MiB: `bad_request` for a message and a worded decision, `invalid_tools`, `invalid_preset`.
- **Files:** `tests/files_contract.rs` also runs the contract's reading rows (`contract::run_reads`) against the service with no blob store. `tests/files_read.rs` drops the checks the contract makes and keeps the rest: stat and the list of links, relative links and `..`, reads at the limit and text that is not UTF-8, search never leading out, version control read directly, the revokes, the prefix canary, a folder swapped for a link, the kit.
