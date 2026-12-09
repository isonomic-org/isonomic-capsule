# Problem reports status

Newest first. The engine's problem reports: the panic hook, the service and model watchers, the log ring, and the SDK's shared crate. Moved here from `docs/status.md`.


## 2026-12-09 · Reports are saved synced, each under a name of its own

- **`Store::save` claims a report's name only if it is free** (`capsule_core::durable::create_new`: a synced part file linked to its name, never over another file), so two reports of one kind in the same millisecond both stay, one as `-1`. `Store::replace` uses `durable::write`. Both sync the file and the folder.
- **Part files left by a save that was killed are swept when the store is opened** (`durable::sweep_folder`: those of a process no longer running). A `.json.part` file an earlier build left is not touched.
- **Tested:** `store.rs` (eight saves at once with one kind and millisecond, all kept with their own contents; a dead writer's part file gone on open), `durable.rs` (a new file never replaces one there; a folder sweep takes dead writers' parts of any target and keeps a live one's).

## 2026-12-09 · Reports are written with `Report::document`

- The reporter writes `Report::document(..)`, whose top-level and built fields keep their documented order in every build; `Store::save` takes the report's kind and any serializable document. A repeated panic is matched on the document's `kind`, `message` and `component.id` as before. Nothing else changed.

## 2026-11-16 · Engine core and reports: the engine's own log rotates; a run of identical panics is one report

- **`logs/engine.log` is written by the engine now**, through `capsule_core::log`. It is rotated past 1 MiB, keeping one previous file (`engine.log.1`), like the services' logs. Lines also go to the terminal when the engine runs in one.
  - Lines from before the Capsule is accepted still go to standard error, so a refused Capsule gets no log written into it.
  - Until now the login agent sent standard error straight into `engine.log` and nothing rotated it.
  - The window's plist should point `StandardErrorPath` at `logs/engine.stderr`, which then holds only what comes before the log opens and a panic's own output. This is a request to the window.
- **A run of identical panics is one report.** A panic with the same message and component as a pending panic report from the last 10 minutes updates that report rather than writing another:
  - `repeats` counts the panics after the first;
  - `when.last_unix_secs` says when the latest was;
  - the report keeps its `id`.
  An engine that panics at every start is relaunched by the login agent each time, so this replaces up to 20 identical reports with one. Other kinds are never merged.
- **Checked:**
  - the log rotates, keeping one previous file, and reopening appends;
  - five panics two minutes apart make one report with `repeats` 4, while a different panic, or the same one after 10 minutes, is its own report;
  - a refused Capsule gets neither a report nor an `engine.log`.

## 2026-11-16 · Problem reports: each report has its own id

- **`SDK_REF` moves to isonomic-sdk `4947e43`** (UI `ecd21d1`). Format 1 gains an optional top-level `id`: 32 hex characters, made when the report is.
- **Every engine report now carries one.** The engine builds every report through `Report::new`, which makes the id. A receiver can drop duplicates by it.
- **Older files:** a report written before ids existed gets one from `isonomic_reports::id::report_id`, derived from its file name and the Capsule's id. That is the window's part, as the sender.
- **Checked:** the planted-content tests now also check that every report's id has the right form, and that two reports from one run differ.

## 2026-11-16 · Problem reports: on the SDK's shared crate

- **`SDK_REF` moves to isonomic-sdk `fedba7d`**: the shared crate `isonomic-reports` (landed at `f1b7376`) with its follow-up (UI at `b4c9670`). It is the window's crate too. Quoted text of any length is now removed from every scrubbed field, and a person's ID becomes `[id removed]` at any length.
- **The engine now uses it** for the format types, the scrubber (the key rule included), backtraces and the generic log rules. The engine's own copies are deleted. `System.macos` is now `os_version`; format 1 still writes it as `macos`.
- **What stays here:** which rules each service follows (`filter::Source::of`), the model server's prefix list (passed to `allow_listed`), the store, the reporter, the log ring, the panic hook and the watchers.
- **Checked:**
  - the planted-content tests pass on the shared rules;
  - a refused Capsule gets no report;
  - conformance passes 31 of 31.
- **Needs the identity stack first.** An `SDK_REF` past `90eb83f` brings in the `identity.get` conformance check, which only the identity stack serves, so this follows step 4.

## 2026-11-16 · Problem reports: the agents host's and the gateway's lines are in the log ring

- The engine's log ring moved to `capsule_core::log`, so every engine crate writes into the one ring a panic report carries. `reports::log` re-exports it.
- The two crates that printed to standard error directly now write through it: the agents host's refused calls (`info: <method> from <app> refused: <code>: …`) and the gateway's chat-template warning. Nothing in the engine prints around it now. The harness and the inference crates print nothing.
- Checked: a refused agents call is in the ring.

## 2026-11-16 · Problem reports: the engine writes its own, in the window's format 1

- **New crate `reports`.** The engine writes reports into the Capsule's `reports/pending/`, named and shaped as the window's own (format 1, `<millis>-<kind>.json`), so the window lists, shows and prunes them with its own. Each is written to a `.part` file and renamed. At most 20 are kept. Nothing is sent; no wire change.
- **Three kinds the window does not write:**
  - `panic`: the engine's panic hook, with a crate-relative backtrace and the last 50 lines of the engine's own log (a ring kept beside standard error);
  - `service_failed`: a bundled service's breaker trips. It names the service, its bundled version, its restarts and how it last ended (`exit code 1`, `signal 9`);
  - `model_server_failed`: a model worker quits unexpectedly (its first crash) and when its breaker trips. It names the model, the server and its version. A deliberate stop or an idle unload is not a failure.
- **`component`** is `engine`, `engine/<service>` or `engine/llama-server`, with its version. The engine adds `service` or `model` beside the window's fields. `tab` is always null. `pins.chat` is empty, since the engine does not know it. The build number and the engine's commit come from the release build (`ISONOMIC_BUILD`, `ISONOMIC_ENGINE_COMMIT`); without them, `dev` and empty.
- **The services are watched from outside.** The engine follows each supervisor's published state; the supervisors and the inference worker are unchanged. The gateway tells the engine of each new model worker (`Gateway::with_on_worker`).
- **What a report never carries.** The scrubber is a copy of the window's, marked to be replaced by the SDK's shared crate when it has one. It turns home paths into `~`, removes quoted text over 40 characters, and cuts the message at 300. It adds one rule the window lacks: a run of 24 or more key characters holding 6 or more digits becomes `[key removed]`. That covers tokens, digests and the person's ID. Service logs get harder rules first:
  - the database keeps only `LOG`, `WARNING`, `ERROR`, `FATAL` and `PANIC` lines, as their severity and first sentence. `STATEMENT`, `DETAIL`, `CONTEXT`, `HINT`, `QUERY` and continuation lines are dropped;
  - the model server keeps only an allow-list of prefixes (loading, the server's start, its errors), so request and slot lines are dropped;
  - every service line loses all quoted text and is cut at 200 characters.
- **Not set up for a refused Capsule.** The hook and watches start only after the Capsule's marker is accepted, so a Capsule from a newer build is left with no `reports/` folder.
- **Checked:**
  - planted content (a prompt, a statement's value, a home path and a token), printed by stand-in services that then fail through the real supervisors, reaches no report, both for the database and for the model server on a manual clock;
  - the hook writes a report with the engine's log before the process ends;
  - names and the keep limit match the window's;
  - a refused Capsule gets no report.
- Lines the agents host and the gateway printed directly were added to the ring in the entry above.
