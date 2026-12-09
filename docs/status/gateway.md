# Gateway status

Newest first. The model gateway: local models through isonomic-inference, the catalogue, downloads and the chat workers. Moved here from `docs/status.md`. Remote model providers have their own file: [Remote model providers](providers.md).

## 2026-12-09 · The time since a stop read from a clock

- `Gateway::with_stop_clock` sets where the time since the person's last stop is read; by default it is the system's monotonic clock, so the engine is unchanged. `settle_after_stop` asks for the slot list only within `slots::AFTER_STOP` on that clock. The agents' stop test drives it, and the reply's own settle, from one manual clock.

## 2026-12-09 · Downloads: the progress callback tested on its own

- The callback a download reports its bytes through is `downloads::Report`; a unit test shows it tells bytes and the total, and tells nothing once the download was cancelled. No behaviour changed.

## 2026-12-09 · Gateway: downloads that stall early, removal during a call, and memory given back

- **A download whose server never answers** now fails as stalled: the stall limit covers sending the request and waiting for the answer's headers too, and opening the connection has a 30 s limit (`fetch`, `redirects::download_client`).
- **`models.remove` during a call on the model:** while the worker is stopped and the file deleted, a call on that model is refused with `model_unavailable` ("was removed") rather than starting a worker on the file about to go, and a call that already held the worker stops it again before answering (`setup`, `Gateway::unless_gone`).
- **A model start gives its memory back as soon as it ends** (`admission::WorkerGate::reserve`): the worker's supervisor holds the reservation and gives it back once the worker is healthy or the start has ended in any way, a start nobody waits for any more or one whose launch failed before the worker's state moved included. Before, such a start kept its reservation until its time limit, and other models were refused meanwhile as "still starting". The state watch stays as a last bound.
- **Cancelled downloads end cleanly:** a cancel stops the download between two writes, never in the middle of one, and a write that still finishes after it never replaces the "cancelled" event, so every follower ends with it; a download started again at once waits for the cancelled run to let go of its part file, and a run that ends late no longer takes a newer run's place (`downloads`). `models.remove` on a model that is not installed deletes what a cancelled or failed download left (its `.part`), and is `not_installed` only when there is nothing. The free-space check before a download counts what the other running downloads still have to write.
- **Tests:** `tests/fetch.rs` (a server that reads the request and never answers), `tests/remove.rs` (a stream during a removal held open by a stand-in worker that holds its stop: refused, no second worker), unit tests in `admission_tests.rs`, and `tests/downloads.rs` (started again at once after a cancel, a chunk landing after a cancel, a cancelled download's part removed, room kept for a running download).

## 2026-12-09 · Gateway: a test model catalogue, its memory floor, and a stand-in model server

- **A test model catalogue** (`gateway::test_catalogue`): with `ISONOMIC_MODEL_MANIFEST=<absolute path>` the engine reads that file in place of the built-in manifest, and logs `model catalogue: the test catalogue <path> (<n> models)`. The format is the built-in one. A `source_url` may also be `http://` on this computer (`127.0.0.1` or `[::1]`, written as the address, with no user name or password); that address is given to the download only, and the download's rules hold as always: the size, the SHA-256 (a file that differs is discarded) and the hops (a download that began on this computer may stay there). Every other address must be https. A model of several files must come over https. A catalogue that cannot be read stops the engine with the reason, so a test never runs on the built-in one by mistake.
- **The built-in manifest is unchanged:** it, and any manifest read by `Manifest::from_json`, takes https sources only. Only a test catalogue reaches an address on this computer.
- **A lower memory floor for tests** (`Gateway::with_memory_floor`): with a test catalogue, `ISONOMIC_MODEL_MEMORY_FLOOR=<bytes>` takes the place of `MEMORY_FLOOR` (16 GiB) in `models.recommended`, in `models.catalogue`'s `fits` and in the picker's recommended model, so a runner with less memory still gets a model. Without a test catalogue the variable is ignored and the log says so; `ISONOMIC_PROFILE` still sets the profile only, and does not move the floor. The memory gate itself is unchanged.
- **A stand-in model server** (`test-support`'s `model-server-standin`, `test_support::standin_server`): a program the engine runs from `ISONOMIC_BUNDLE_DIR/llama-server-<triple>/llama-server`. It answers `--version`, listens on the `--host` and `--port` given, requires the per-launch API key, answers `GET /health` and streams `POST /v1/chat/completions` one word at a time. Its reply is scripted in `standin-reply.json` beside it (`reply`, optional `reasoning`, optional `hold_after`), since the engine passes a model server no variables of its own. With `hold_after`, the first fresh request sends that many words and then nothing until the client closes it, as a stopped turn does; a request whose last message is the assistant's gets the rest of the reply after that text. Each chat request is appended to `standin-requests.jsonl` beside it. It answers no tool calls and no embeddings.
- **Tests:** the catalogue's rules (`test_catalogue_tests.rs`); a download from loopback installed, one with a wrong checksum refused, and the lower floor giving an 8 GiB machine a model only when set (`tests/test_catalogue.rs`); the engine's choice of catalogue (`bin/isonomic-capsule/src/catalogue.rs`); the stand-in program streaming its script behind its key, a held reply ended by the client and continued, and an unreadable script (`crates/test-support/tests/standin_server.rs`).

## 2026-12-09 · Gateway: a model that always reasons, where reasoning is off

- **Where reasoning is always off** (`ReasoningPolicy::AlwaysOff`, Intel Macs), a model that always reasons could never answer, so the engine never picks or offers it: `local:default`, `local:smallest`, `models.recommended` and the slow-machine default pass over it (`Catalogue::answers`, used by `smallest`, `default_for` and `first_model`); `models.list` leaves it out, as a model the caller cannot use; `models.download` refuses it with `unsupported`; `models.stream`, embeddings and `sessions.create` naming it are refused with `unsupported` and the plain reason "this model always reasons, and reasoning is off on this computer".
- **`models.catalogue`** still hides such a model that is not installed. One already installed stays listed, with `fits: false` and that reason as `fit_reason`, so the setup screen shows it and can remove it.
- **The policy is the gateway's** (`Gateway::with_reasoning_policy`, this machine's by default) and its workers run with it, so tests choose it rather than reading the machine they run on. Tests cover the catalogue (installed and not), the defaults, the download and chat refusals, a title on such a model going out with no reasoning choice, its worker being marked as always reasoning, and that no built-in model is split into several files (the engine downloads and loads one file per model).

## 2026-12-09 · Built on SDK 3d1c130 and inference d197971; models that always reason

- **Pins:** `SDK_REF` `3d1c130` (the harness stays at `78b8f36`, the SDK's pin), `INFERENCE_REF` `d197971`. The model library now brings faster readiness, metrics and state reasons, keeping a model loaded for a set time, resumable downloads and entries made of several files; the engine keeps its own download path for now.
- **A model that always reasons is marked so** (`LocalLlama::with_always_reasons`, from the catalogue's `always_reasons`): a request that would ask it to answer with reasoning off is refused with a plain reason before the server starts. Its title asks with no reasoning choice, so the title still comes (cleaned of thinking). On a machine where reasoning is always off, such a model could never answer, so it is not offered in `models.catalogue` there.
- Session streams in the SDK's client may now end as "fell behind" (`SessionUpdate::Behind`); the engine's tests and example handle it.

## 2026-12-09 · Gateway: bounded model replies and download hops

- **Model replies are bounded** (`gateway::reply_bounds`), for local models and remote providers alike, on every `Gateway::chat` stream: 8 MiB of text, reasoning, tool names and arguments together; 128 tool calls; 2 MiB of arguments per call; 256 bytes per tool name. A remote reply's event-stream line is read up to 1 MiB and an event up to 4 MiB. Past a bound the stream ends with "The model's reply was larger than this computer accepts: ...", the offending chunk is not handed on, and nothing more is read.
  - The agents host joins tool-call fragments under the same bounds (`ToolCalls::push`) and fails the step with `model.too_large`. The error is **not transient**: the same step would most likely bring the same reply again, and on a provider each try is paid for.
- **Download hops** (`gateway::redirects`): a model download follows at most 5 hops, only to `https` addresses, and never to an address with a user name or password (`FetchError::Redirect`, nothing written). A download that began on this computer's own plain address may stay on such addresses. The size and checksum rules hold after any hop: a file larger than the catalogue's is still refused or cut off.
- **Tests:** `gateway/tests/reply_bounds.rs` (each bound against a scripted provider, and a local model's reply), `gateway/tests/fetch_redirects.rs` (hops followed, too many, in the clear, with credentials, an oversized file after a hop), `agents/tests/reply_bounds.rs` (the step fails for good, no tool runs), and unit tests.

## 2026-11-27 · Gateway: the model setup, and tools

- **`models.catalogue`** (shell only): every chat and embedding model of the manifest, in its order, each with its `models.info` detail (state included). The manifest is the only source of local models, so an installed model is always one of its entries.
  - `fits` and `fit_reason` come from the machine, never from what is free now (`gateway::fit`). Below `MEMORY_FLOOR` nothing is recommended, and the reason gives the machine's memory and the floor. A model over the profile's ceiling (`Profile::max_model_bytes`) is not recommended. Nor is one whose manifest entry asks for more memory (`min_ram_gb`) than the machine has: "Needs a Mac with at least 32 GB of memory to run well. This Mac has 16 GB, so other apps would slow down." An entry without `min_ram_gb` is not recommended when it would need more than three quarters of the memory while it runs. On a slow machine (models on the processor alone, or the low profile), a chat model bigger than `SLOW_CHAT_MODEL` is not recommended, because it answers slowly. What a model needs while it runs is estimated as its file, a fifth more for the conversation, and half a GiB for the runtime.
  - `about` and `publisher` are the manifest entry's own (the inference library's 36-model catalogue).
- **`models.remove`** (shell only): `unknown_model`, `download_running` while its download runs, `not_installed` without the whole file. A model whose worker runs is unloaded first; a later stream naming it gets `model_unavailable`.
- **Tools:** a stream's tools go to the model server (a schema that is not a JSON object is `bad_request`), assistant messages keep their calls and tool messages their `tool_call_id`. Call fragments are forwarded as `tool_calls` deltas, and the stop is `tool_calls`. The `--jinja` flag is now the inference library's own in chat mode, so the gateway no longer passes it.
- **Tests:** `tests/model_setup.rs` (catalogue on 16 and 8 GB, an app refused, a tool stream against the fake server, removing a loaded model), `tests/downloads.rs` (remove during and after a download), and the fit rules' unit tests.

## 2026-11-16 · Gateway: a model stays loaded for its profile's idle time

- A local model's worker is unloaded after the profile's idle time (`Profile::model_idle_unload`): 5 min on low, 15 min on standard, never on high. Before this, every profile used the inference supervisor's default, 5 min. On the 16 GB Intel Mac (standard), a reader who answered after 5 minutes paid a cold load (about 5 s there) and a full re-read of the conversation. The test covers each profile and the default.
- A pass over the docs: deferrals since done are marked so in their area files; the known limitations of version 1 are listed above.
- **A database left by an engine killed outright is stopped before the next one starts.** The Intel Mac showed it: after `kill -9` of the engine, the model server was gone (its guardian), but PostgreSQL and the cache kept running until the next start.
  - Reaping (#23) already stopped them, by the engine's pid files in the run directory.
  - If the run directory had been cleaned meanwhile, the next engine missed the old database. Its own server could not start on the locked data directory, and its readiness probe answered from the old server's socket. Checked here: the new engine "started" against a server it did not own.
  - Now the service's own pid file (PostgreSQL's `postmaster.pid`) is read when the engine's is gone.
  - Tested on a real PostgreSQL with a real orphan: the first engine is a child process killed with SIGKILL, in both cases (`crates/supervisor/tests/orphan_database.rs`, opt-in).

## 2026-11-16 · Gateway and agents: what a first-time user can hit

- **Downloads survive a quit, sleep or lost connection** (`gateway::fetch`, in place of the model library's downloader, which always started over and could wait forever on a dead connection).
  - The file arrives as `<name>.part`; the next attempt continues it with a range request, re-reading what is on disk into the checksum. A server that ignores the range gets a clean restart.
  - A transfer that sends nothing for 60 s fails and keeps its part. Progress starts from what is already on disk.
  - Only a whole file whose SHA-256 matches is renamed into place, so a half file never counts as installed. A part that fails the checksum is thrown away; a whole part left before its rename installs without a request.
  - An explicit cancel also keeps the part, for the next attempt.
- **Disk space is checked before a download starts**: the bytes still missing plus 1 GiB to spare. Without room the call is refused (`too_large`, the nearest code the wire has) in plain words: "There is not enough free disk space to download Qwen3.5 2B: it needs 2.4 GB and 0.9 GB is free. Free up some space, then try again." A volume that cannot be read is not refused.
- **A crash mid-turn leaves the session usable.** Checked by dropping an engine's runtime mid-reply, with nothing shut down, and starting another on the same Capsule:
  - the socket binds again;
  - the interrupted turn is sealed `interrupted`;
  - the session takes the next message and the turn ends `done`;
  - no worker process is left behind.
- **On the Intel Mac** (`later_turns`, capsule `fad9379`, the 2B model, idle): turn 1 first text 11.73 s; turns 2 and 3 first text 0.42 s and 0.39 s (each about 8 s in all).

## 2026-11-16 · Gateway and agents: later turns reuse the conversation's cache

- **Why the second turn was slow** (27.5 s to first text on the Intel Mac, against 7.1 s for the first): every turn read the previous reply again from scratch. Found from llama.cpp `b12387`'s own slot logs with Qwen3.5 2B, through the engine's gateway and agents host (`crates/agents/tests/real_model.rs`). There were two causes:
  - **The title step evicted the conversation.** The worker had one slot, and the title prompt differs from the conversation's, so the next turn found the title's cache.
  - **The model's chat template drops the empty thinking block** (`<think>\n\n</think>`) from every reply before the latest request. The model wrote the reply after that block, so the cached tokens stop matching at the start of the previous reply, even on a slot of its own. This is the larger cost: on a slow machine it grows with every long answer.
- **Chat workers now run two slots of 8192 tokens** (`-np 2 -c 16384`): the conversation keeps one and the title takes the other. This costs about 116 MB more resident memory with the 2B model (2.73 → 2.84 GB).
- **Qwen3.5 models get their own template with one line changed** (`crates/gateway/templates/history-kept.jinja`, written into `<models>/templates/` and passed with `--chat-template-file`): earlier replies keep the empty thinking block, as when they were written. The template is checked identical in the 0.8B and 2B models. Other models keep their own template.
- **Measured here** (4 cores, 2B model, three turns of a day plan, the title running after turn 1), first text for turns 2 and 3:
  - before: 3.1 s and 2.6 s, reading 597 and 497 tokens again;
  - two slots only: 2.9 s and 2.8 s;
  - two slots and the template: 0.36 s and 0.37 s, reading only the new 23–25 tokens (the slot keeps 100%).
- **`ModelClient::caps` reports the real context:** the model's window cut to the worker's slot (8192), not the catalogue's 262144. Compaction works from this number.
- **Refused agents calls are logged** with their method, app and code (`info: sessions.continue from com.isonomic.chat refused: continue_refused: …`).
- **Continue after a stop on the first token** was checked against the real server, and the engine does not refuse it. With a one-character first token ("-", "#", "7") or a five-character one ("Hello", "Under"), the continued turn ends `done`. A stop before any text leaves nothing to continue, and the engine says so (`continue_refused`, "There is no partial reply to continue.").

Earlier entries: [Gateway, earlier](gateway-earlier.md).
