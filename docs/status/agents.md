# Agents: status

Newest first. The host for agent sessions (`crates/agents`), over the harness host. Entries of 16 Nov 2026 are in [agents-2026-11-16.md](agents-2026-11-16.md), of 15 Nov and earlier in [agents-2026-11-15.md](agents-2026-11-15.md).

## 2026-12-09 · Attachment links hold up when sends, purges and stores overlap

- **What links are for:** reading an attachment back never depends on its link (the blob persists); links let a purge delete a blob the host stored once no session uses it. The comments now say so.
- **Two sends of the same new blob to one session:** each records that it holds the link (`session_blob_sends`, a new schema step that only adds a table). A refused send removes the link only when no other unanswered send holds it and none was taken; a taken send clears the records and the link stays.
- **A purge and a send:** choosing the host blobs to delete, removing the purged sessions' links and deleting those blobs' rows is one registry transaction (`broker::Blobs::delete_picked`); files go after. A send's link write checks in its own transaction that the blob is still a whole blob of the app, so a send comes either before the purge (the blob stays, its link now marked as the host's) or after it (`not_found`, nothing linked). A refused send that was the last link of a host blob deletes it. A rerun of a purge finds nothing left; a crash between rows and files leaves only files with no row, which count in no quota.
- **A blob the host stores** is linked in the transaction that makes its row (`broker::Blobs::create_with`), so a crash before its bytes are written leaves a linked, incomplete blob that the session's purge deletes, not one that counts in the quota forever. A failed write deletes the blob and its link together.
- **Tests** (`agents::blobs`, each overlap driven step by step through channels): a refused send keeps a link another send holds, whichever answers first, and two refused sends leave none; a send linking a host blob before a purge keeps it and after one answers `not_found`; a put stopped after its first step is purged and frees the quota; a blob whose link write fails leaves no row and no file.

## 2026-12-09 · Attachments in agent sessions are the app's own blobs

- **The agents host reads attachments from the engine's blob store** (`agents::EngineBlobs`, over `broker::Blobs`), no longer from memory. An attachment block in `sessions.send` names a blob the app stored with `blobs.put`; the same file and row stay the app's and count in its quota. The engine binary opens one blob store for `blobs.*` and the host (`agents::start_with_blobs`).
- **What is taken:** only a whole blob of the session's own app. Another app's blob, a blob not yet written to its size and a blob the shell stored answer `not_found`. A block whose `bytes` or `media_type` differ from the blob's row answers `bad_request`. The engine extracts no text: the model sees the block's `text`, as the app sent it.
- **Links** (`session_blobs` in `registry.db`, a new schema step that only adds a table; `made` marks a blob the host stored): `sessions.send` writes the link of each attachment before the host takes the message, and removes the links it made if the host refuses it. A crash in between leaves at worst a link to a message that was never taken. After a restart the earlier messages are rebuilt with their attachments, and the same blob can be sent again: reading works because the blob itself persists, not because of the link. Links only tell a purge which host blobs a session still uses.
- **A blob the host itself stores** (`put`) is the session's app's, in its quota, linked to the session and marked as the host's (`made` on its link). **A purge** removes the purged sessions' links and never deletes a blob the app stored itself, which it may use elsewhere: it deletes only the host's blobs for those sessions that no other session links.
- **Tests:** `tests/attachments.rs`: an attachment reaches the model, its link already in the registry; after a restart the history and a new send both carry it; another app's, a half-written and the shell's blob answer `not_found`; a size or media type mismatch answers `bad_request` and reaches no model; an attached blob still counts in the quota. After a purge, the app still reads its own attached blob. Unit tests (`agents::blobs`): a refused send removes only the links it made; only a whole app blob is read; a purge keeps the app's own blob, deletes the file and row of a host blob linked only to purged sessions, and keeps one another session links.

## 2026-12-09 · A session's preset is the one its models were checked on

- **An app's `presets.put` and `sessions.create` take turns** (`agents::preset_order`): `sessions.create` checks every model the preset names against the app's manifest and the host then creates the session from the preset's latest version, so a version stored in between could have run on models nobody checked. Now the check and the creation see the same version. Other apps and the shell are not held up. Still open: the check at each turn (`agents::turn_model`) reads the preset's latest version, not the one the session runs on; that waits for a way to read a preset at a given version.

## 2026-12-09 · Agents: a cancel wakes the replies only for a turn that runs

- **`sessions.cancel`** (`agents::cancel`) first opens the session as the caller. A session that does not exist, or that belongs to another app, answers `not_found` and touches nothing else.
- **Only then, and only if the session has a turn open,** is the gateway told a reply stopped. That wakes the replies in flight and makes the next reply wait for the stopped one's slot, which every session on the model server shares. A cancel of an idle session stops nothing and makes no reply wait.
- **Test:** `tests/gateway_turn.rs`: during a running reply, another app's cancel and one for a made-up session answer `not_found` and leave the gateway's stop signal (`stops()`) unchanged; the owner's cancel changes it.

## 2026-12-07 · Agents: the remote-model rule at every turn

- **Before a turn begins** (`sessions.send`, `sessions.continue`), a session whose reply or title model is a connected provider's model is checked against the manifest of the app that owns it, as it stands then (`agents::turn_model`). An app's call uses its own manifest; the window's call on an app's session uses that app's approved manifest. Refused as `unknown_model`, like a new session on that model.
- **Not checked:** sessions on local models, and the person's own sessions made by the window. A turn already running when the manifest changes finishes.
- **Why there:** the model client calls the gateway as the engine, because a model request does not say which session it is for.
- **Tests:** `tests/remote_model.rs`, against a scripted provider: a remote id resolves, reports the provider's context length (or 128 000) and no prefill, tool calls come back whole, `local:` never names a remote model; a session runs a whole turn on the provider, is refused once its app loses `remote` (from the app and from the window), and goes on when it is allowed again.

## 2026-11-27 · Agents: tool calls on local models

- **`GatewayModel`** now says `tools: true`. The harness's tools go to the model as tool definitions (their input schema as JSON text). Earlier calls go back on the assistant message under the harness's call id, and each result is a tool message answering that id; structured results are sent as JSON text.
- **Streamed fragments are joined by index** (`agents::tool_calls`, one small type, to be replaced by the inference library's joiner when it lands). Each whole call is a `ModelEvent::ToolCall`, in index order, and the reply ends `ToolUse`. A call with no arguments gets `{}`.
- **The request code moved** to `agents::model_request`, to keep `model.rs` small.
- **Test:** `tests/model_tools.rs`, against the fake model server's two interleaved calls.
