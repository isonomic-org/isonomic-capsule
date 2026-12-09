# Agents: status

Newest first. The host for agent sessions (`crates/agents`), over the harness host. Entries of 15 Nov 2026 and earlier are in [agents-2026-11-15.md](agents-2026-11-15.md).

## 2026-12-09 · Attachments in agent sessions are the app's own blobs

- **The agents host reads attachments from the engine's blob store** (`agents::EngineBlobs`, over `broker::Blobs`), no longer from memory. An attachment block in `sessions.send` names a blob the app stored with `blobs.put`; the same file and row stay the app's and count in its quota. The engine binary opens one blob store for `blobs.*` and the host (`agents::start_with_blobs`).
- **What is taken:** only a whole blob of the session's own app. Another app's blob, a blob not yet written to its size and a blob the shell stored answer `not_found`. A block whose `bytes` or `media_type` differ from the blob's row answers `bad_request`. The engine extracts no text: the model sees the block's `text`, as the app sent it.
- **Links** (`session_blobs` in `registry.db`, a new schema step that only adds a table; `made` marks a blob the host stored): `sessions.send` writes the link of each attachment before the host takes the message, and removes the links it made if the host refuses it. A crash in between leaves at worst a link to a message that was never taken. After a restart the earlier messages are rebuilt with their attachments, and the same blob can be sent again.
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

## 2026-11-16 · Agents: after a stop, the next reply waits until the model server has ended the stopped one

- **#79 did not hold on the Mac.** A continue straight after a stop still went to slot 1 and read 268 prompt tokens (2.97 s), so the cause was confirmed. No timed wait ran: the continue came later than #79's window, yet slot 0 was still busy.
- **What the engine does now:** a reply sent within 3 s of a stop first asks the model server's own slot list (`GET /slots`, with the launch's key) until no slot is working. It asks every 20 ms, for at most 1 s (`gateway::slots`). The server then gives it the slot whose cache matches it best, which is the conversation's. The engine logs `reply: the model server's slots were free after N ms`.
  - If a slot is still working at 1 s, the reply goes anyway, and the log says so.
  - If the server gives no slot list, the engine waits about one token gap instead (#79's rule), and the log says why.
- **The certain fix needs the inference repo.** That fix is to name the slot in the request (the server's `id_slot`), so a continue simply queues behind the stopped task on its own slot. But the provider builds the request body from `ChatRequest`, which is frozen and has no such field. It is a request to the inference library.
- **Checked:**
  - against a local stand-in for the slot list: the reply waits until the stopped task has ended, it waits no longer than the limit, and a refused or missing slot list is said so, with the launch's key checked;
  - the stop test still passes, on the fallback, since the fake model server has no slot list.
- **The Mac check:** `turn_stages`'s stop-then-continue case now fails unless the continue lands on prompt 1's slot and evaluates fewer than 64 prompt tokens. It prints `continue: slot N (T prompt tokens); the conversation's slot is M`.

## 2026-11-16 · Agents: a continue after a stop lands on the conversation's slot

- **What the Mac measured:** a continue straight after a stop reached first text in about 5 s in three of five runs, and in 0.2 s in the other two.
- **The likely cause:** the chat worker has two slots. A stopped reply's request was dropped only when its next token came, and the model server frees the slot only when it next tries to send that reply a token. A continue sent before then found the conversation's slot busy, went to the other slot, which holds no cache of the conversation, and read the whole prompt again.
- **What the engine does now:**
  - **The stop drops the reply's request at once.** `sessions.cancel` raises `Gateway::reply_stopped`. A reply being written wakes on it, checks its own stop flag, and lets go.
  - **The next reply waits for the slot** (`agents::settle`). The engine remembers when a reply was stopped and how far apart its last tokens came. The next reply, a continue or a new prompt, waits until about one token gap plus 50 ms has passed since the stop, at most 600 ms, or 450 ms when fewer than two tokens came. It then finds the conversation's slot free.
  - **The wait is logged** as `reply: waited N ms for the stopped reply's slot`.
- **Checked:**
  - against the fake model server: a reply being written ends at once when it is stopped, the next reply waits the settle time and the log says so, and a reply long after a stop does not wait;
  - the settle times in a unit test.
- **The Mac check:** `turn_stages` gains a third case: a chat whose second prompt is stopped at its first text and continued at once. It prints the engine's `reply:` lines, the model server's slot and prompt-token lines for the continue, and "continue after a stop: first text".

## 2026-11-16 · Agents: the title rules now hold on the standard profile

- **#77 did not hold on the Mac.** A second prompt sent at once still waited 6.4 s: the title's model request started within about 0.2 s of the turn ending, and never yielded.
- **Why:** #77 told titles apart by the model `local:smallest`, which the preset names as its title model. But the harness uses that model only on the low profile. On the standard and high profiles, which Omar's Mac is, the title names the reply's own model. So no title matched, and none waited or yielded.
- **The fix:** a title is told apart by the harness's own title instruction, its system prompt (`harness_log::history::TITLE_PROMPT`), whatever model it names.
- **The engine says what each title did,** in its log:
  - `title: waiting 2000 ms for quiet`;
  - `title: sent`;
  - `title: yielded before it was sent`;
  - `title: yielded while it was being written`.
  `turn_stages` prints these lines in its timeline. The test no longer counts the first text twice; that had made the Mac run fail on its own bookkeeping.
- **Checked:**
  - the adapter tests now ask for titles on the reply's own model, as the standard profile does;
  - **new: through the whole engine on the standard profile,** a second prompt sent as soon as the first reply ends is answered in well under the quiet period, the chat gets its quick title, the model server never sees a title request, and the engine logs that the title yielded;
  - with the title rules off, the same test fails, because the chat gets the model's title, so it does test the fix.

## 2026-11-16 · Agents: a person's prompt never waits behind a title

- **What the Mac measured** (`turn_stages`, the 2B model). A second prompt sent as soon as the first reply ended reached its first text after 4.8 s, the same instant the title was written. One sent after the title took 1.8 s. The cache was reused either way (25 prompt tokens evaluated on turn 2), and the check took microseconds.
- **Why:** after turn 1 the harness writes the chat's title inside that turn, on the model's other slot, re-reading about 200 tokens. A new prompt waits for the turn, and so for the title.
- **What the engine does now** (`GatewayModel::with_title_quiet`, on in the engine):
  - a title request waits `TITLE_QUIET` (2 s) after its turn before it is sent;
  - if a person's turn begins meanwhile (`sessions.send` or `sessions.continue`, through `Gateway::foreground_began`), the title ends at once with `title.yielded`;
  - it also ends at once if the turn begins while the title is being written. Its model request is then dropped, so the model server stops it.
  The harness then gives the chat its quick title from the first prompt, and runs the person's turn. Replies never wait.
- **Title requests are told apart** by the harness's own title instruction, which is their system prompt (`harness_log::history::TITLE_PROMPT`). The model a title names depends on the profile: on the standard and high profiles it is the reply's own model.
- **What the engine cannot do alone:**
  - **cancel a prompt evaluation already running on the model server.** A batch in progress finishes first, which is why the quiet period matters most;
  - **try the model title again after the next turn.** The harness marks a chat titled before it tries, and gives the quick title when a title step fails;
  - **reuse the conversation slot's cache for the title.** The harness builds the title with its own system prompt, so it shares no prefix with the conversation.
  These are requests to the harness.
- **Checked:**
  - on tokio's paused clock: a title that meets a turn in its quiet period yields unsent, one that meets none is sent after the period, and a reply is sent at once;
  - against the fake model server: a title being written yields the moment a turn begins.
- **The Mac check:** `turn_stages` now fails if the second prompt sent at once reaches its first text later than one and a half times the after-title case plus a second. The engine's title rules are on in it.

## 2026-11-16 · Agents: harness `ae4f1a7`, chat preset version 3

- Pins: isonomic-sdk `99630cc`, harness `ae4f1a7`.
  - Chat preset version 3 asks for shorter answers, with `max_output_tokens = 1024`.
  - No request is larger than the model's window: the context the gateway reports (8192 per slot) minus the reply's limit.
  - A message too long for it ends its turn `failed` with `context.too_large`.
  - The window is the picked model's, when a session names one. Conformance: 30 of 30.
- **Measured here** (4 cores, llama.cpp `b12387`). Through the engine, "Plan one day in Lisbon." in six fresh sessions (`real_model`'s `the_same_first_request_in_fresh_sessions`).
  - **Qwen3.5 2B:** 182 to 368 tokens. Warm runs took 15 to 26 s, with first text in 0.3 to 1.8 s; the first run took 43 s with the model's load. On the same server and prompt, preset version 2 wrote 902 and 1080 tokens in 92 and 81 s.
  - **Quality, 2B:** it refused none of the six. Every reply names real places (Belém Tower, the Jerónimos Monastery, São Jorge Castle, Alfama, Chiado). Every one also has mistakes: Porto's sights placed in Lisbon, a "Louvre Palace Museum", a train to Funchal.
  - **Qwen3.5 0.8B:** 110 to 227 tokens in 4 to 8 s warm. It refused none, but nearly every place is invented or in another city, as before.
- **On the Intel Mac** (release build 96, acceptance check): the second turn's first text went from 27.5 s to 2.62 s with the cache fix of #53.

## 2026-11-16 · Gateway and agents: the model picker and the agents follow-ups (isonomic-sdk #30, harness #41 and #42)

- `models.list` and `models.info` mark the model `models.recommended` names for this machine (`ModelInfo.recommended`).
- `sessions.create` takes a `model`: trimmed, at most 128 characters (`agents::MAX_MODEL_NAME`), blank means the preset's own, then checked with the `models.stream` rule (`unknown_model`, `model_unavailable`, `unsupported`, and `capability_denied` from `proto::auth`), and passed to the host's create-time override.
- A model name the gateway does not know fails the turn with a reason ("The model … is not available on this computer.") rather than falling back to another model.
- Chat preset version 2 with no engine tools offered: the persona takes the most likely reading instead of asking, and the tools paragraph is gone. Measured against llama.cpp `b12387` with this exact prompt, 24 replies each: Qwen3.5 0.8B refused or asked to clarify 1 in 24 (about 1 in 6 before) but still invented places in most replies; Qwen3.5 2B refused none and named real Lisbon places in all 24.
- `SessionSummary.model` reports the picked model (absent for the preset's own).
- **Model rules, as the SDK has them:** a name is checked with `proto::agents::model_name`, so a blank name is now `bad_request` instead of meaning the preset's own model. The app's manifest is checked before the model is looked up (`capability_denied` before `unknown_model`), so an app learns nothing about models it may not use. Every model a preset the app stored names is held to the same rule: its reply model (unless the session names its own) and its title model, which runs either way. Built-in presets, and the engine's own `local:default` and `local:smallest`, are not.
- **Streams end with `session_ended { reason: purged }`** when the host ends a subscription, so an app can tell a purge from a dropped connection.
- **`approvals.user_action`** (shell only) mints the token with the engine's own resolver, the one the host verifies decisions with; it holds for the app named, that session and that approval.
- **`artifacts.get` comes in chunks** of at most `CHUNK_BYTES` from `offset` (fewer with `length`). Reading at or past the end of a body that is not empty is `bad_request`.
- Pins: isonomic-sdk `12ddf2f` (main with #30), harness `9a3809f`. Conformance: 30 of 30, with `agents.model_rules` and `agents.session_ended`.
