# Engine status: earlier entries

Newest first. Moved out of [the engine status](../status.md) to keep it under the size limit.

## 2026-12-04 · Robustness pass

- **The token key is linked into place whole.** It was written in place, so a crash mid-write left a short `secrets/token.key` that stopped every later start. Each create writes its own part file, so two at once agree on the one key on disk. The Capsule marker is now synced before its rename.
- **A recovery restore can be retried** after one that failed having stored its seed: it takes the next key generation with no kept seed. A fork kept before a restart is no longer overwritten by the next one.
- **Connections:** a tool server's or sign-in server's answer is refused as soon as it passes the cap, not after it is all read. Only the return carrying the sign-in's own `state` can end a sign-in, and a silent client no longer holds the page. A sign-in finishing after its connection was removed no longer keeps its credential. Tested.
- **Flaky tests:** stand-in programs are written by a child process, so a fork elsewhere cannot make them "text file busy". The connected-apps test waits for the first turn's title before scripting the next turn.
- **Review fixes:** the sign-in page reads each connection on its own, at most 16 at once, so silent clients hold neither the page nor the engine's descriptors; its tests run on the real clock with no wait to pass. A sign-in's credential is written on a blocking thread with no lock held, then deleted again if the connection was removed meanwhile. `Connections::sign_ins_done` waits for background sign-ins, and the connection tests wait on change events, not sleeps. `write_executable` lives in the new `test-support` crate.
- **Open, ported supervisor (needs approval):** a failed spawn leaves a service at Starting; the log pump stops at the first line that is not UTF-8.

## 2026-12-04 · Tests on the new chat preset

- **The chat preset at the harness pin (version 8) offers display widgets** whenever the model calls tools, so a local chat session's request now carries tools even with `engine_tools` off. The inference testkit's fake model server answers any request with tools by calling tools, so the plain-reply tests (`gateway_turn`, `session_model`, `crash_recovery`, `older_capsule`, `title_yields`) ran each turn to its steps budget. Their model is now wrapped as one that calls no tools (`PlainReplies` in the agents test support); the engine itself is unchanged.

## 2026-11-27 · The model setup, and tools on local models

- **Pins:** `SDK_REF` 91c8d2a (connections, `models.catalogue`, `models.remove`), `UI_REF` 6e0c4a5, `INFERENCE_REF` 1e9c5c3 (tool calls on the local provider, and the 36-model catalogue with `publisher`, `about` and `min_ram_gb`), the harness at 077909e, as the SDK pins it.
- **`models.catalogue`** lists every chat and embedding model of the manifest, installed or not, with its state, a publisher and a Recommended or Not recommended label for this machine (`fits`, `fit_reason`). See [Gateway](status/gateway.md).
- **`models.remove`** deletes an installed model's file, unloading its worker first.
- **Tools reach local models**, through `models.stream` and agent sessions alike. See [Agents](status/agents.md).
- **The broker's connections seam:** `Services.connections` (`broker::Connections`) answers `connections.*`, and its changes go to the shell's status subscription as `connection` events, beside `service_status`. The engine passes `NoConnections` (every call `unsupported`) until the tool server connections land in the next pull request. The conformance run uses an in-memory stand-in (`agents/tests/conformance_support`), which reaches no server, for the SDK's connection checks.
- **`NoModels`** answers `models.catalogue` with an empty list and `models.remove` with `unknown_model`.
