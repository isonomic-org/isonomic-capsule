# Gateway status

Newest first. The model gateway: local models through isonomic-inference, the catalogue, downloads and the chat workers. Moved here from `docs/status.md`. Remote model providers have their own file: [Remote model providers](providers.md).

## 2026-12-27 · Maker logos and licence limits reach the window

- **Pins:** `INFERENCE_REF` `f0b92f3`: maker logos and monograms, fuller links, more chat and search models, models whose licences have limits (each with its limit in one sentence), and the sd-server runner (not ready yet).
- **`models.maker` sends a logo only where the library draws one** (`Maker::mark()`: a public build may show it and this build has the file); otherwise no logo, and the window draws the maker's letters.
- **A licence's limit goes out as `licence_terms.conditions`**, first, then what the licence asks in return, beside `commercial: limits` and any excluded regions, so the window shows it before the download.
- **Only the window downloads a model whose licence has limits** (`models.download` from an app is `capability_denied`), so the person sees the limit first. An installed one is used like any other. The library refuses a licence that grants no rights in the US; the engine does not check where the person is.
- **A model of several files waits** (`Catalogue::entries`): the engine downloads and loads one file per model, so the 13 built-in models split into several files or made of parts (all drafts today) are left out of `models.catalogue`, `models.info` and `models.download` until downloads fetch every file. The defaults are one file.
- **Not on the wire yet:** the SDK carries neither a maker's hand-set monogram nor its logo file, so the window keeps its own images and draws a first letter.

## 2026-12-27 · Built on the catalogue's new kinds, ready for when their engines run

- **Pins:** `INFERENCE_REF` `dcbc3d0`: the catalogue knows image, video, voice and music, packages made of several parts, and the audio.cpp worker. Their engines (sd-server, audio.cpp) are not ready yet, so the built-in list still holds text, search and speech only; a kind reaches `models.catalogue` as soon as the library offers a model of it, with no engine change here.
- **Licence limits are the library's rule now:** it refuses a model whose licence sets limits, so the engine's own check is gone.
- **Kinds are passed on as the library's word**, so a new kind needs no list here.
- **A worker may listen on a socket** (`WorkerAddress`): the slot check asks only a worker on a port.
- **Test catalogues give each model its own checksum** (`test_support::fake_sha256`): the library refuses two entries with the same weights.

## 2026-12-27 · The catalogue's 36 models, with makers, licences and links

- **Pins:** `INFERENCE_REF` `87a857a` (the catalogue records: 36 models, 27 text, 7 search, 2 speech, from 14 makers, in 37 downloads) with `SDK_REF` at `cf5ddd2` (`ModelFacts` and `models.maker` came in `553b152`); the harness stays at `beefcda`, as that SDK pins it.
- **`models.catalogue` lists every kind the library holds** (text, search and speech today), not only chat and embedding models, and each entry carries its facts (`gateway::Facts`): `kind`, `jobs`, `maker`, `links` (model card first, then website, code, paper, announcement), `licence_terms`, `languages` and `released`. An entry gets facts only when it is the built-in package itself, so a test catalogue's entries get none. A kind the library adds later is passed on as its word; the engine keeps no list of kinds to show.
- **A licence with limits on commercial use is not offered** (`Facts::picked`); one already installed stays listed so it can be removed. No built-in licence has limits today.
- **`models.maker { id }`** (shell only) answers a maker's name, parent, links (`website`, `code`, `hub`) and logo permission, or `not_found`. No maker has a logo yet, so the window draws the first letter.
- **The list ships with the engine:** nothing fetches a newer list.
- **A model worker's start counts only once llama-server logs `listening on http://<its address>`** (from the new inference pin), so another program that took the port is not taken for it. The model server stand-in now logs that line; tests whose stand-in only sleeps beside a fake server turn the wait off.
- **Tests:** `facts::tests`, `setup::tests`.

## 2026-12-26 · A 32 GB Linux computer is offered 32 GB models

- **Memory reads in whole gigabytes, rounded up, everywhere** (`capsule_core::whole_gb`): a system reports a little less than it has, never more. A 32 GB Linux computer reports about 31.3 GiB (MemTotal 32 820 000 kB), which the nearest-gigabyte reading made 31 GB, so models whose manifest asks for 32 GB (`min_ram_gb`) were "Not recommended" with "This computer has 31 GB". The floor (`gateway::meets_floor`), the per-model minimum and every fit sentence now read the same whole gigabytes, and so does a problem report's `memory_gb` (which had its own copy of the old rounding). Closes #271.
- **Tests:** `hardware::tests` (16 GB and 32 GB MemTotal read as 16 and 32, 15 GiB as 15) and `fit::tests` (a 32 GB Linux computer runs a 32 GB model and says "32 GB").

## 2026-12-25 · A 16 GB Linux computer is offered local models, and fit sentences name the computer in use

- **The memory floor reads the machine's memory as a person does** (`gateway::meets_floor`): to the nearest gigabyte (since 2026-12-26 rounded up, above). A 16 GB Linux computer reports a little under 16 GiB (MemTotal 16 868 503 552 bytes, the firmware and kernel keep some), so every model was "Not recommended" and `models.recommended` answered `insufficient_memory`. It now meets the 16 GiB floor in `models.recommended`, `models.catalogue`'s `fits` and the picker's recommended model; a 15 GB machine is still under it. A test catalogue's lower floor is read the same way. Closes #257.
- **The fit sentences say "computer" off a Mac** (`gateway::machine_kind`): "This computer has 16 GB of memory…" on Linux, "This Mac…" on a Mac, as before. Closes #259.
- **Tests:** `fit::tests` (the Linux MemTotal meets the floor, 15 GB does not, no sentence names a Mac off a Mac) and `tests/model_setup.rs` (the reason names this machine's kind).

## 2026-12-23 · Downloads: a full disk gets its space back

- **A download that fills the disk** (or the person's quota) deletes what it wrote and fails with "the disk is full, so what was downloaded was deleted. Free up some space, then try again" (`FetchError::DiskFull`). Before, the part stayed and kept the disk full. After any other failure the part still stays for the next attempt. An error the system reports only when the file is flushed counts too. Test: `fetch::tests`.

## 2026-12-13 · Downloads: a continued part that fails its checksum starts over once

- **A fetch that continued an earlier attempt's part and then fails its checksum fetches the file once more from its start, in the same call** (`gateway::fetch`). A part is synced only when its attempt ends, so after a power cut it may end in bytes that never reached the disk; the download used to fail and had to be asked for again. A file fetched whole that fails its checksum is not fetched again, and neither is one whose server did not continue the part: asking again would bring the same file. Before the second fetch, followers are told the download stands at nothing received, so the room other downloads are counted to need is right while it is asked for. Closes QA-19 of the review of 8 Dec.
- **Tests** (`tests/fetch.rs`, a loopback server in the test): a corrupt leftover, a whole leftover that is not the model, a file wrong from its start (one request), a leftover whose second fetch is wrong too (two requests, then the failure), a leftover the server did not continue (one request), and the progress told before the second fetch.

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

Earlier entries: [Gateway, earlier](gateway-earlier.md).
